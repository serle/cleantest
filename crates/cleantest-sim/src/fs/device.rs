//! A block device's own node in the crash model. The node is a sparse file of the device's size,
//! too large to keep an image of, so the model keeps the opposite record: before each write
//! through the world, the bytes the write replaces (`<world>/crash/devices/<dev>-<ino>/u<n>-<at>`).
//!
//! - **A flush** (`fsync`, `fdatasync` of the node) drops the records: what was written is on the
//!   device.
//! - **A crash** writes them back, newest first: what no flush covered is gone.
//! - **A failed flush of the device** keeps them past any later flush (`l<n>-<at>`): the cache
//!   dropped those writes, and no later flush brings them back.
//!
//! A store through a mapping of the node is not seen, so it is not recorded.

use core::ops::Range;
use std::{
    format, fs, io,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::fs::{FileExt, MetadataExt},
    },
    path::{Path, PathBuf},
    string::String,
    vec,
    vec::Vec,
};

use cleantest_process::kernel::fd_path;
use worldports::OpenOptions as WorldOpenOptions;

use super::{Shared, SimFile, crash::Crash};

/// One record of a device node: its number (the order it was written in), where its bytes
/// belong, whether a failed flush dropped its write, and its path.
struct Undo {
    n: u64,
    at: u64,
    dropped: bool,
    path: PathBuf,
}

fn undos(rec: &Path) -> io::Result<Vec<Undo>> {
    let mut out = Vec::new();
    for e in fs::read_dir(rec)?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let dropped = match name.as_bytes().first() {
            Some(b'u') => false,
            Some(b'l') => true,
            _ => continue,
        };
        let Some((n, at)) = name[1..].split_once('-') else { continue };
        let (Ok(n), Ok(at)) = (n.parse(), at.parse()) else { continue };
        out.push(Undo { n, at, dropped, path: e.path() });
    }
    out.sort_by_key(|u| u.n);
    Ok(out)
}

impl Crash {
    fn device_dir(&self, m: &fs::Metadata) -> PathBuf {
        self.dir.join("devices").join(format!("{}-{}", m.dev(), m.ino()))
    }
    /// The record of the device node `m` describes; `None` for any other file.
    pub(super) fn device_record(&self, m: &fs::Metadata) -> Option<PathBuf> {
        if !m.is_file() || !self.dir.join("devices").exists() {
            return None;
        }
        Some(self.device_dir(m)).filter(|d| d.exists())
    }
    /// Starts the record of the device node at `real`: every byte it holds is on the device.
    pub(super) fn start_device(&self, real: &Path) -> io::Result<()> {
        self.locks()?;
        fs::create_dir_all(self.device_dir(&fs::metadata(real)?))
    }
    /// A write through the world is about to replace `span` of the device node at `real`: the
    /// bytes there now are kept, under the node's lock.
    pub(super) fn before_device_write(&self, real: &Path, span: Range<u64>) -> io::Result<Option<u64>> {
        let f = fs::File::open(real)?;
        let m = f.metadata()?;
        let Some(rec) = self.device_record(&m) else { return Ok(None) };
        let end = span.end.min(m.len());
        if span.start >= end {
            return Ok(None);
        }
        let _g = self.locks()?.lock(m.dev(), m.ino(), || {
            let _ = fs::remove_file(rec.join("aside"));
        })?;
        let mut old = vec![0; usize::try_from(end - span.start).unwrap_or(0)];
        f.read_exact_at(&mut old, span.start)?;
        // Numbered after every record there is, so a crash undoes them in the order of the
        // writes whichever process made each.
        let n = undos(&rec)?.last().map_or(0, |u| u.n + 1);
        let aside = rec.join("aside");
        fs::write(&aside, old)?;
        fs::rename(aside, rec.join(format!("u{n:020}-{}", span.start)))?;
        Ok(Some(n))
    }
    /// A flush of the device node at `real` that covers only the writes recorded as `covered`
    /// (an NVMe flush covers the writes completed before it was submitted): those are on the
    /// device, the rest still in its cache.
    pub(super) fn device_flushed_only(&self, real: &Path, covered: &[u64]) -> io::Result<()> {
        let m = fs::metadata(real)?;
        let Some(rec) = self.device_record(&m) else { return Ok(()) };
        let _g = self.locks()?.lock(m.dev(), m.ino(), || {})?;
        for u in undos(&rec)?.into_iter().filter(|u| !u.dropped && covered.contains(&u.n)) {
            fs::remove_file(u.path)?;
        }
        Ok(())
    }
    /// Whether the device node recorded in `rec` holds a write no flush has covered.
    pub(super) fn device_unflushed(&self, rec: &Path) -> bool {
        undos(rec).is_ok_and(|u| !u.is_empty())
    }
    /// A flush of the device node recorded in `rec`: every write it covers is on the device.
    pub(super) fn device_flushed(&self, rec: &Path) -> io::Result<()> {
        for u in undos(rec)?.into_iter().filter(|u| !u.dropped) {
            fs::remove_file(u.path)?;
        }
        Ok(())
    }
    /// The device under the node recorded in `rec` dropped its cache: no later flush makes the
    /// writes since the last one durable.
    pub(super) fn device_dropped(&self, rec: &Path) -> io::Result<()> {
        for u in undos(rec)?.into_iter().filter(|u| !u.dropped) {
            fs::rename(&u.path, rec.join(format!("l{:020}-{}", u.n, u.at)))?;
        }
        Ok(())
    }
    /// The crash, for the device node at `real` recorded in `rec`: every recorded write undone,
    /// newest first, but for the bytes `torn` keeps of the last one (its number, offset and
    /// length), which reached the device.
    pub(super) fn restore_device(&self, real: &Path, rec: &Path, torn: impl FnOnce(u64, u64, u64) -> u64) -> io::Result<()> {
        let f = fs::OpenOptions::new().write(true).open(real)?;
        let mut all = undos(rec)?;
        let mut torn = Some(torn);
        while let Some(u) = all.pop() {
            let old = fs::read(&u.path)?;
            // Only a write no failed flush dropped can be the one in flight at the power loss.
            let kept = match torn.take() {
                Some(t) if !u.dropped => usize::try_from(t(u.n, u.at, old.len() as u64)).unwrap_or(usize::MAX).min(old.len()),
                _ => 0,
            };
            f.write_all_at(&old[kept..], u.at + kept as u64)?;
            fs::remove_file(u.path)?;
        }
        f.sync_all()
    }
}

impl Shared {
    /// `opts` as a file at the model path `model` opens with them: a block device ignores
    /// `O_TRUNC`, as Linux's does, so its node keeps its size.
    pub(super) fn open_options(&self, path: &Path, opts: &WorldOpenOptions) -> WorldOpenOptions {
        let mut opts = *opts;
        if opts.is_truncate() && self.is_device_node(path) {
            opts.truncate(false);
        }
        opts
    }
    fn is_device_node(&self, path: &Path) -> bool {
        self.device_node(&super::model_path(&super::parts(path))).is_some()
    }
    /// `fs.write` of `bytes` to the device node `path` names (at `real`), if it names one: written
    /// from the device's start, the node's size kept.
    pub(super) fn write_device(&self, path: &Path, real: &Path, bytes: &[u8]) -> Option<io::Result<()>> {
        if !self.is_device_node(path) {
            return None;
        }
        let write = || {
            self.crash()?.before_device_write(real, 0..bytes.len() as u64)?;
            fs::OpenOptions::new().write(true).open(real)?.write_all_at(bytes, 0)
        };
        Some(write())
    }
    /// A write of `len` bytes through `file` at `at` (its cursor when `None`) is about to
    /// happen: a device node keeps the bytes it replaces.
    pub(super) fn before_write(&self, file: &SimFile, at: Option<u64>, len: usize) -> io::Result<()> {
        if !file.device || len == 0 {
            return Ok(());
        }
        let at = match at {
            Some(at) => at,
            None => io::Seek::stream_position(&mut &file.f)?,
        };
        self.crash()?.before_device_write(&fd_path(file.f.as_fd()), at..at.saturating_add(len as u64)).map(drop)
    }
    /// A call on descriptor `fd` is about to rewrite `span` of its file (`fallocate`'s punch or
    /// zero): a device node keeps the bytes it replaces.
    pub(super) fn before_rewrite(&self, fd: BorrowedFd<'_>, span: Range<u64>) -> io::Result<()> {
        if self.files().root.get().is_none() || self.process.machine.host.lock().machine.blocks().is_empty() {
            return Ok(());
        }
        self.crash()?.before_device_write(&fd_path(fd), span).map(drop)
    }
    /// Refuses a resize of a block device's node (`EINVAL`, as `ftruncate` of a block device
    /// answers): a device has the size it has.
    pub(super) fn refuse_device_resize(&self, fd: BorrowedFd<'_>) -> io::Result<()> {
        if self.files().root.get().is_none() || self.process.machine.host.lock().machine.blocks().is_empty() {
            return Ok(());
        }
        let label: String = self.label(fd);
        if self.device_node(&label).is_some() {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        Ok(())
    }
}
