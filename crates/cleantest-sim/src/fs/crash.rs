//! The crash model's records: the durable image of each file (a whole-file image and the range
//! images published after it, in order) and the pending namespace operations, kept in
//! `<world>/crash/` so every participant's durability points reach one model.
//!
//! - **An image is written aside and published in one step** (`rename` over the record), under
//!   the file's lock of the table, never across the real sync call.
//! - **A namespace operation's intent is recorded before the real call**; the directory's
//!   `fsync` makes it durable (drops the intent).
//! - **A writeback error** at a durability point marks the file's dirty pages lost
//!   (`writeback.rs`): a later sync keeps their durable bytes until a write rewrites them.
//! - **A crash** reverts every pending intent, newest first, then restores every file of the
//!   world to its whole-file image with each later range image laid over it; a file with no
//!   image is empty (its bytes were never synced). On a machine that tears writes, a prefix of
//!   each file's last unsynced write is laid over that (`torn.rs`). What each file then holds is
//!   its durable image from there on, so a second crash keeps it.
//! - **A clean reboot** makes every file's bytes durable first, but for the pages a writeback
//!   error lost, and drops every intent: nothing is in flight when the machine stops.
//!
//! A model checker tried recorders killed at any step: a crash restores only whole images, keeps
//! every byte whose sync returned and none that was not synced, and reverts each name whose
//! directory was not.

use core::{
    ops::Range,
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};
use std::{
    borrow::ToOwned,
    collections::BTreeMap,
    format, fs,
    io::{self, Read, Seek, SeekFrom, Write},
    os::unix::fs::{FileExt, MetadataExt},
    path::{Path, PathBuf},
    string::{String, ToString},
    sync::{Mutex, OnceLock},
    vec,
    vec::Vec,
};

use super::{
    SimFs,
    locks::LockTable,
    torn,
    writeback::{DIRECT, LOST},
};

/// How many bytes of a file's last unsynced write a crash keeps: the file, the write's number
/// among the file's writes this boot, its offset and its length.
pub(super) type Torn<'a> = &'a dyn Fn(&Path, u64, u64, u64) -> u64;

/// A namespace operation, as its intent records it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum NameOp {
    /// A new file or directory `name` in `dir` (`open` with create, `create_dir_all`, a link).
    Create { dir: PathBuf, name: PathBuf },
    /// `name` in `dir` removed; `keep` holds its inode (a hard link in `pending/`), or `None`
    /// for a directory.
    Remove { dir: PathBuf, name: PathBuf, keep: Option<PathBuf> },
    /// `from` renamed to `to`; `keep` holds the inode `to` named before, if any.
    Rename { from: PathBuf, to: PathBuf, keep: Option<PathBuf> },
}

impl NameOp {
    /// The directories whose `fsync` makes the operation durable.
    fn dirs(&self) -> Vec<PathBuf> {
        match self {
            Self::Create { dir, .. } | Self::Remove { dir, .. } => vec![dir.clone()],
            Self::Rename { from, to, .. } => {
                let (a, b) = (parent(from), parent(to));
                if a == b { vec![a] } else { vec![a, b] }
            }
        }
    }
    /// Returns the operation's intent record, with the directories still pending: one field per
    /// line, the pending directories `\0`-separated on the last.
    pub(crate) fn encode(&self, pending: &[PathBuf]) -> String {
        let p = |x: &Path| x.display().to_string();
        let o = |x: &Option<PathBuf>| x.as_deref().map(p).unwrap_or_default();
        let body = match self {
            Self::Create { dir, name } => format!("create\n{}\n{}\n", p(dir), p(name)),
            Self::Remove { dir, name, keep } => format!("remove\n{}\n{}\n{}\n", p(dir), p(name), o(keep)),
            Self::Rename { from, to, keep } => format!("rename\n{}\n{}\n{}\n", p(from), p(to), o(keep)),
        };
        let dirs: Vec<String> = pending.iter().map(|d| p(d)).collect();
        format!("{body}{}\n", dirs.join("\0"))
    }
    /// Returns the operation and pending directories an intent record holds; `None` for a record
    /// cut short (its recorder was killed mid-write) or of no known kind.
    pub(crate) fn decode(text: &str) -> Option<(Self, Vec<PathBuf>)> {
        let mut l = text.split('\n');
        let kind = l.next()?;
        let mut path = || l.next().map(PathBuf::from);
        let (op, rest) = match kind {
            "create" => (Self::Create { dir: path()?, name: path()? }, l.next()?),
            "remove" => {
                let (dir, name, keep) = (path()?, path()?, path()?);
                (
                    Self::Remove {
                        dir,
                        name,
                        keep: (!keep.as_os_str().is_empty()).then_some(keep),
                    },
                    l.next()?,
                )
            }
            "rename" => {
                let (from, to, keep) = (path()?, path()?, path()?);
                (
                    Self::Rename {
                        from,
                        to,
                        keep: (!keep.as_os_str().is_empty()).then_some(keep),
                    },
                    l.next()?,
                )
            }
            _ => return None,
        };
        let dirs = rest.split('\0').filter(|d| !d.is_empty()).map(PathBuf::from).collect();
        Some((op, dirs))
    }
}

fn parent(p: &Path) -> PathBuf {
    p.parent().map(Path::to_path_buf).unwrap_or_default()
}

/// The crash model of one machine's files.
pub(crate) struct Crash {
    pub(super) dir: PathBuf,
    locks: OnceLock<LockTable>,
    seq: AtomicU64,
    /// This process marked a file's pages lost (`writeback.rs`); with the world's `lost-any`
    /// marker, a write checks for lost pages only once one exists.
    pub(super) lost_any: AtomicBool,
    /// The error sequence each descriptor this process opened sampled at its open
    /// (`writeback.rs`): `(dev, ino, sample)` by descriptor number.
    pub(super) samples: Mutex<BTreeMap<i32, (u64, u64, u64)>>,
    /// The machine tears writes (`crash: { torn: true }`): each file's last unsynced write is
    /// recorded.
    pub(super) torn: bool,
}

impl Crash {
    /// The model whose records live in `dir` (`<world>/crash`), made on first use; `torn` when
    /// the machine tears writes.
    pub(crate) fn new(dir: PathBuf, torn: bool) -> Self {
        Self {
            torn,
            dir,
            locks: OnceLock::new(),
            seq: AtomicU64::new(0),
            lost_any: AtomicBool::new(false),
            samples: Mutex::new(BTreeMap::new()),
        }
    }
    /// Makes the records' directories and the lock table, or maps the table another process of
    /// the world made.
    pub(crate) fn ready(&self) -> io::Result<()> {
        self.locks().map(drop)
    }
    pub(super) fn locks(&self) -> io::Result<&LockTable> {
        if let Some(t) = self.locks.get() {
            return Ok(t);
        }
        for d in ["files", "names", "pending"] {
            fs::create_dir_all(self.dir.join(d))?;
        }
        let path = self.dir.join("locks");
        // The test process makes the table before its first child exists; a child maps it.
        let t = match LockTable::create(&path) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => LockTable::join(&path)?,
            r => r?,
        };
        Ok(self.locks.get_or_init(|| t))
    }
    pub(super) fn record_dir(&self, dev: u64, ino: u64) -> PathBuf {
        self.dir.join("files").join(format!("{dev}-{ino}"))
    }
    /// The next number of a record, unique across every recorder of the machine (`O_EXCL`).
    fn next(&self, under: &Path, prefix: &str) -> io::Result<(u64, fs::File, PathBuf)> {
        loop {
            let n = self.seq.fetch_add(1, Ordering::Relaxed);
            let p = under.join(format!("{prefix}{n:020}"));
            match fs::OpenOptions::new().write(true).create_new(true).open(&p) {
                Ok(f) => return Ok((n, f, p)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e),
            }
        }
    }

    /// A durability point over `real`: the whole file and its length (`range: None`, `fsync`,
    /// `fdatasync`), or only the file range `range` (`msync` with `MS_SYNC`). The image is copied
    /// aside and published by one `rename`, under the file's lock.
    pub(crate) fn durable(&self, real: &Path, range: Option<Range<u64>>) -> io::Result<()> {
        let locks = self.locks()?;
        let m = fs::metadata(real)?;
        if m.is_dir() {
            // `real` may be a descriptor's link (`/proc/self/fd/N`): the directory it names.
            return self.durable_dir(&fs::canonicalize(real)?);
        }
        if let Some(rec) = self.device_record(&m) {
            let _g = locks.lock(m.dev(), m.ino(), || {})?;
            // A range of a device node is a mapping's `msync`, whose stores are not recorded.
            return if range.is_none() { self.device_flushed(&rec) } else { Ok(()) };
        }
        let rec = self.record_dir(m.dev(), m.ino());
        fs::create_dir_all(&rec)?;
        let aside = rec.join("aside");
        let _g = locks.lock(m.dev(), m.ino(), || {
            let _ = fs::remove_file(&aside);
        })?;
        if rec.join(LOST).exists() {
            // A writeback error left pages clean but not durable: they keep their durable bytes
            // in the image; every other page is the file's own.
            let bytes = self.composed(&rec, real, &m)?;
            match &range {
                None => {
                    fs::write(&aside, &bytes)?;
                    fs::write(rec.join("len"), bytes.len().to_string())?;
                    fs::rename(&aside, rec.join("base"))?;
                    self.drop_ranges(&rec)?;
                    let _ = fs::remove_file(rec.join(DIRECT));
                }
                Some(r) => {
                    let at = usize::try_from(r.start).unwrap_or(usize::MAX).min(bytes.len());
                    let end = usize::try_from(r.end).unwrap_or(usize::MAX).min(bytes.len());
                    self.publish_range(&rec, &aside, r.start, &bytes[at..end.max(at)])?;
                }
            }
            return torn::synced(&rec, range.as_ref());
        }
        let mut src = fs::File::open(real)?;
        let len = src.metadata()?.len();
        match &range {
            None => {
                fs::copy(real, &aside)?;
                fs::write(rec.join("len"), len.to_string())?;
                fs::rename(&aside, rec.join("base"))?;
                self.drop_ranges(&rec)?;
                // Bytes written with `O_DIRECT` are durable with the rest now.
                let _ = fs::remove_file(rec.join(DIRECT));
            }
            Some(r) => {
                let end = r.end.min(len);
                let mut buf = vec![0; usize::try_from(end.saturating_sub(r.start)).unwrap_or(0)];
                src.seek(SeekFrom::Start(r.start))?;
                src.read_exact(&mut buf)?;
                self.publish_range(&rec, &aside, r.start, &buf)?;
            }
        }
        torn::synced(&rec, range.as_ref())
    }
    /// Removes every range image: each published before a whole-file one is inside it.
    fn drop_ranges(&self, rec: &Path) -> io::Result<()> {
        for e in fs::read_dir(rec)?.flatten() {
            if e.file_name().to_string_lossy().starts_with('r') {
                fs::remove_file(e.path())?;
            }
        }
        Ok(())
    }
    /// Publishes `bytes` as the range image at `start`, written aside first.
    fn publish_range(&self, rec: &Path, aside: &Path, start: u64, bytes: &[u8]) -> io::Result<()> {
        fs::write(aside, bytes)?;
        let (n, _, slot) = self.next(rec, "n")?;
        fs::remove_file(slot)?;
        fs::rename(aside, rec.join(format!("r{n:020}-{start}")))
    }

    /// An `fsync` of directory `dir`: every pending operation in it is durable.
    fn durable_dir(&self, dir: &Path) -> io::Result<()> {
        for (path, op, mut dirs) in self.intents()? {
            let before = dirs.len();
            dirs.retain(|d| d != dir && fs::canonicalize(d).ok().as_deref() != Some(dir));
            if dirs.is_empty() {
                if let NameOp::Remove { keep: Some(k), .. } | NameOp::Rename { keep: Some(k), .. } = &op {
                    let _ = fs::remove_file(k);
                }
                fs::remove_file(path)?;
            } else if dirs.len() != before {
                let aside = path.with_extension("aside");
                fs::write(&aside, op.encode(&dirs))?;
                fs::rename(aside, path)?;
            }
        }
        Ok(())
    }

    /// Records `op`'s intent, before the real call makes it.
    pub(crate) fn intend(&self, op: &NameOp) -> io::Result<()> {
        self.locks()?;
        let (_, mut f, _) = self.next(&self.dir.join("names"), "i")?;
        f.write_all(op.encode(&op.dirs()).as_bytes())
    }

    /// A path in `pending/` to keep an inode alive by a hard link (a pending unlink's file).
    pub(crate) fn keep(&self, real: &Path) -> io::Result<PathBuf> {
        self.keep_in(real, &self.dir.join("pending"))
    }
    /// A path in `pending`, a directory on `real`'s own filesystem (a real mount's), to keep
    /// its inode alive by a hard link.
    pub(crate) fn keep_in(&self, real: &Path, pending: &Path) -> io::Result<PathBuf> {
        self.locks()?;
        let (_, _, p) = self.next(pending, "k")?;
        fs::remove_file(&p)?;
        fs::hard_link(real, &p)?;
        Ok(p)
    }

    fn intents(&self) -> io::Result<Vec<(PathBuf, NameOp, Vec<PathBuf>)>> {
        let names = self.dir.join("names");
        if !names.exists() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        for e in fs::read_dir(names)?.flatten() {
            if e.path().extension().is_some() {
                let _ = fs::remove_file(e.path());
                continue;
            }
            let text = fs::read_to_string(e.path())?;
            // An intent a killed recorder left half written names nothing to revert.
            if let Some((op, dirs)) = NameOp::decode(&text) {
                out.push((e.path(), op, dirs));
            }
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out)
    }

    /// The crash: every pending operation reverted (newest first), then every regular file under
    /// each of `roots` restored to its durable image, with the prefix `torn` keeps of its last
    /// unsynced write. Every participant is gone first, so no recorder runs. What each file
    /// holds then is recorded as its durable image, so the next crash restores it to that.
    pub(crate) fn crash(&self, roots: &[PathBuf], torn: Torn<'_>) -> io::Result<()> {
        let mut intents = self.intents()?;
        intents.reverse();
        for (path, op, _) in intents {
            revert(&op);
            fs::remove_file(path)?;
        }
        for root in roots {
            each_file(root, &mut |p, m| match self.device_record(m) {
                Some(rec) => self.restore_device(p, &rec, |n, at, len| torn(p, n, at, len)),
                None => self.restore(p, m.dev(), m.ino(), torn),
            })?;
        }
        // The records name files by inode, and a file removed since may have given its inode to
        // another: every record goes, and each file that is there is recorded as it stands.
        if self.dir.join("files").exists() {
            fs::remove_dir_all(self.dir.join("files"))?;
            fs::create_dir_all(self.dir.join("files"))?;
            for root in roots {
                each_file(root, &mut |p, m| if self.device_record(m).is_some() { Ok(()) } else { self.durable(p, None) })?;
            }
        }
        // The reboot empties every page cache: no page is lost any more; and it mounts every
        // filesystem again.
        self.clear_aborts()?;
        let _ = fs::remove_file(self.lost_marker());
        self.lost_any.store(false, Ordering::Relaxed);
        Ok(())
    }

    /// The clean stop before a reboot: every regular file under each of `roots` that `skip`
    /// does not name made durable as it stands (a page a writeback error lost keeps its durable
    /// bytes), and every pending operation outside `skip` made durable with it.
    pub(crate) fn settle(&self, roots: &[PathBuf], skip: &dyn Fn(&Path) -> bool) -> io::Result<()> {
        for root in roots {
            each_file(root, &mut |p, _| if skip(p) { Ok(()) } else { self.durable(p, None) })?;
        }
        for (path, op, _) in self.intents()? {
            if op.dirs().iter().any(|d| skip(d)) {
                continue;
            }
            if let NameOp::Remove { keep: Some(k), .. } | NameOp::Rename { keep: Some(k), .. } = &op {
                let _ = fs::remove_file(k);
            }
            fs::remove_file(path)?;
        }
        Ok(())
    }

    /// The images now recorded for the file of `(dev, ino)`, restored into `real`, with the
    /// prefix `torn` keeps of its last unsynced write laid over them.
    pub(super) fn restore(&self, real: &Path, dev: u64, ino: u64, torn: Torn<'_>) -> io::Result<()> {
        let rec = self.record_dir(dev, ino);
        let mut image = self.image(&rec)?;
        let mut f = fs::OpenOptions::new().read(true).write(true).open(real)?;
        if let Some(w) = torn::last_write(&rec) {
            let live = f.metadata()?.len();
            let len = w.span.end.min(live).saturating_sub(w.span.start);
            let kept = usize::try_from(torn(real, w.nth, w.span.start, len).min(len)).unwrap_or(0);
            if kept > 0 {
                let at = usize::try_from(w.span.start).unwrap_or(usize::MAX);
                if image.len() < at + kept {
                    image.resize(at + kept, 0);
                }
                f.read_exact_at(&mut image[at..at + kept], w.span.start)?;
            }
        }
        f.set_len(0)?;
        f.write_all(&image)?;
        f.sync_all()
    }
    /// The durable image recorded in `rec`: the whole-file image with each later range image
    /// laid over it in publish order; empty when nothing was ever synced.
    pub(super) fn image(&self, rec: &Path) -> io::Result<Vec<u8>> {
        let mut image = if rec.join("base").exists() { fs::read(rec.join("base"))? } else { Vec::new() };
        let mut ranges: Vec<PathBuf> = if rec.exists() {
            fs::read_dir(rec)?
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('r')))
                .collect()
        } else {
            Vec::new()
        };
        ranges.sort();
        for r in ranges {
            let name = r.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let at = name.rsplit('-').next().and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
            let bytes = fs::read(&r)?;
            if image.len() < at + bytes.len() {
                image.resize(at + bytes.len(), 0);
            }
            image[at..at + bytes.len()].copy_from_slice(&bytes);
        }
        Ok(image)
    }

    /// The images of the file at `real` as the world starts it: durable from the start.
    pub(crate) fn start(&self, real: &Path) -> io::Result<()> {
        self.durable(real, None)
    }
}

/// Undoes one namespace operation; one whose name is not there is a no-op (its recorder died
/// between the intent and the real call).
fn revert(op: &NameOp) {
    match op {
        NameOp::Create { dir, name } => {
            let p = dir.join(name);
            if p.is_dir() {
                let _ = fs::remove_dir_all(&p);
            } else {
                let _ = fs::remove_file(&p);
            }
        }
        NameOp::Remove { dir, name, keep } => {
            let p = dir.join(name);
            match keep {
                Some(k) => {
                    let _ = fs::hard_link(k, &p);
                    let _ = fs::remove_file(k);
                }
                None => {
                    let _ = fs::create_dir(&p);
                }
            }
        }
        NameOp::Rename { from, to, keep } => {
            if to.exists() {
                let _ = fs::rename(to, from);
            }
            if let Some(k) = keep {
                let _ = fs::hard_link(k, to);
                let _ = fs::remove_file(k);
            }
        }
    }
}

/// Runs `f` on every regular file under `dir`, with its metadata.
pub(super) fn each_file(dir: &Path, f: &mut dyn FnMut(&Path, &fs::Metadata) -> io::Result<()>) -> io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for e in fs::read_dir(dir)?.flatten() {
        let t = e.file_type()?;
        let p = e.path();
        if t.is_dir() {
            each_file(&p, f)?;
        } else if t.is_file() {
            f(&p, &e.metadata()?)?;
        }
    }
    Ok(())
}

/// The name `p` has in its directory, split.
pub(crate) fn split(p: &Path) -> (PathBuf, PathBuf) {
    (parent(p), p.file_name().map(PathBuf::from).unwrap_or_else(|| "".to_owned().into()))
}

impl SimFs {
    /// Makes the crash model's lock table now, before any child exists to make it.
    pub(crate) fn crash_ready(&self) -> io::Result<()> {
        self.0.crash()?.ready()
    }
}
