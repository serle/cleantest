//! Real mounts: a path a test declares under `world.fs.mounts` lives on a real ext4 or
//! hugetlbfs, in a per-test directory under the root the workspace's `real_mounts:` names.
//!
//! The SUT's path keeps its name: `/var/lib/desk/wal` under `{ real: ext4 }` is
//! `<real_mounts.ext4>/cleantest-<uid>/<pid>-<start>-<target hash>/<slug>-<n>/fs/var/lib/desk/wal`,
//! the same names as the world's directory in RAM. The journal, the faults and the crash model
//! apply on the way, as for an ordinary file; what the filesystem says of itself (`statfs`,
//! `fstatfs`, `statx`) is the real kernel's. Each type is probed when the world is built (the
//! root exists, is a directory this user can write, and is that type), and every refusal is a
//! load error naming the declared path. At the world's end the directory is removed, or, when
//! the test failed, renamed to `<root>/cleantest-<uid>/kept/<slug>-<n>` (a rename keeps every
//! inode number), with `mounts.yaml` beside the world's evidence; a hugetlbfs directory's
//! files are listed there and removed, since they pin real huge pages.

use std::{
    borrow::ToOwned,
    collections::{BTreeMap, BTreeSet},
    env, eprintln,
    ffi::{CString, OsStr},
    format,
    fs::{self, DirBuilder},
    io,
    os::unix::fs::{DirBuilderExt, MetadataExt},
    path::{Component, Path, PathBuf},
    process,
    string::String,
    sync::atomic::{AtomicBool, Ordering},
    vec::Vec,
};

use cleantest_machine::HUGETLBFS_MAGIC;
use serde::Deserialize;
use thiserror::Error;
use worldports::StatFs;

use super::{Shared, SimFs, crash::Crash};
use crate::{WorldError, dirs::kept_root, error::refused};
use cleantest_process::kernel::statfs_of;

/// `EXT4_SUPER_MAGIC` (ext2 and ext3 share it).
const EXT4_MAGIC: u64 = 0xEF53;

/// The real filesystem a declared path must be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum RealKind {
    /// A real ext4: its inode reuse, its block size.
    Ext4,
    /// A real hugetlbfs: the real kernel's huge-page files, at the mount's page size.
    Hugetlbfs,
}

impl RealKind {
    /// The name `real:` and `real_mounts:` spell.
    fn name(self) -> &'static str {
        match self {
            Self::Ext4 => "ext4",
            Self::Hugetlbfs => "hugetlbfs",
        }
    }
    /// The `f_type` a root of this type has.
    fn magic(self) -> u64 {
        match self {
            Self::Ext4 => EXT4_MAGIC,
            Self::Hugetlbfs => HUGETLBFS_MAGIC,
        }
    }
}

/// `world.fs.mounts.<path>`: `{ real: ext4 }` or `{ real: hugetlbfs }`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields, expecting = "`{ real: ext4 }` or `{ real: hugetlbfs }`")]
pub(crate) struct MountDecl {
    real: RealKind,
}

/// The key a refusal names.
fn key(path: &str) -> String {
    format!("world.fs.mounts.{path}")
}

/// Checks the declaration's own errors (no filesystem is read): each path absolute, outside the
/// views of the machine and the model tmpfs, not inside another, and no declared file on a
/// hugetlbfs (whose files are not written with `write(2)`).
pub(super) fn check(mounts: &BTreeMap<String, MountDecl>, files: &BTreeMap<String, String>) -> Result<(), WorldError> {
    for (p, d) in mounts {
        let model = normal(p).ok_or_else(|| refused(key(p), format!("`{p}` is not absolute; a real mount names its full path")))?;
        let top = model.trim_start_matches('/').split('/').next().unwrap_or("");
        if model == "/" || ["proc", "sys"].contains(&top) || model == "/dev" || under(&model, "/dev/shm") {
            return Err(refused(
                key(p),
                format!("`{p}` is not a path a real mount may take: `/`, `/proc`, `/sys`, `/dev` and the model tmpfs `/dev/shm` are the world's own"),
            ));
        }
        if let Some(outer) = mounts.keys().filter(|o| *o != p).find(|o| normal(o).is_some_and(|o| under(&model, &o))) {
            return Err(refused(key(p), format!("`{p}` is inside the real mount `{outer}`: one real filesystem per declared tree")));
        }
        if d.real == RealKind::Hugetlbfs
            && let Some(f) = files.keys().find(|f| normal(f).is_some_and(|f| under(&f, &model)))
        {
            return Err(refused(
                "world.fs.files",
                format!("`{f}` is under the real hugetlbfs `{p}`, whose files are not written with `write(2)`: the SUT creates and maps them"),
            ));
        }
    }
    Ok(())
}

/// `p` absolute with `.` and `..` read and no trailing `/`; `None` when relative.
fn normal(p: &str) -> Option<String> {
    let path = Path::new(p);
    if !path.is_absolute() {
        return None;
    }
    let mut parts: Vec<String> = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::ParentDir => drop(parts.pop()),
            _ => {}
        }
    }
    Some(format!("/{}", parts.join("/")))
}

/// Whether `model` is `at` or below it.
fn under(model: &str, at: &str) -> bool {
    model == at || at == "/" || model.strip_prefix(at).is_some_and(|r| r.starts_with('/'))
}

/// One declared path on a real filesystem.
pub(super) struct RealMount {
    /// The declared path, as the SUT names it.
    model: String,
    kind: RealKind,
    /// The root `real_mounts:` names for the type.
    root: PathBuf,
    /// `<root>/cleantest-<uid>/<pid>-<start>-<target hash>/<slug>-<n>`.
    test_dir: PathBuf,
    /// `<test_dir>/fs`: the SUT's path joined under it is the real file.
    fs_root: PathBuf,
    /// `<test_dir>/pending`: a pending unlink's inode, kept on the same filesystem.
    pending: PathBuf,
}

/// The world's real mounts, and whether they have ended.
#[derive(Default)]
pub(super) struct RealMounts {
    mounts: Vec<RealMount>,
    ended: AtomicBool,
}

impl RealMounts {
    /// Probes each declared type's root and makes the per-test directories; `world_fs` is the
    /// world's `fs/` in RAM, whose names they repeat.
    pub(super) fn build(decl: &BTreeMap<String, MountDecl>, world_fs: &Path) -> Result<Self, WorldError> {
        if decl.is_empty() {
            return Ok(Self::default());
        }
        let (config, roots) = configured()?;
        let rel = relative(world_fs).ok_or_else(|| {
            refused(
                key(decl.keys().next().map_or("", String::as_str)),
                format!("the world's directory {} is not under a `cleantest-<uid>` root", world_fs.display()),
            )
        })?;
        let mut mounts = Vec::new();
        let mut probed = BTreeSet::new();
        for (p, d) in decl {
            let name = d.real.name();
            let root = roots.get(name).ok_or_else(|| {
                refused(
                    key(p),
                    format!(
                        "`{p}` needs a real {name}, and `real_mounts.{name}` is not set in {}: name a directory on a {name} the test user can write",
                        config.display()
                    ),
                )
            })?;
            if probed.insert(name) {
                probe(d.real, root).map_err(|why| refused(key(p), format!("`{p}` needs a real {name}: {why}")))?;
            }
            let made = |e: io::Error| refused(key(p), format!("`{p}`: the per-test directory under {}: {e}", root.display()));
            let test_dir = owned_dirs(root, &rel).map_err(made)?;
            let fs_root = root.join(&rel);
            let at = fs_root.join(p.trim_start_matches('/'));
            dir_0700(&at).map_err(made)?;
            let pending = test_dir.join("pending");
            dir_0700(&pending).map_err(made)?;
            mounts.push(RealMount {
                model: normal(p).unwrap_or_else(|| p.clone()),
                kind: d.real,
                root: root.clone(),
                test_dir,
                fs_root,
                pending,
            });
        }
        Ok(Self {
            mounts,
            ended: AtomicBool::new(false),
        })
    }

    /// The real mount the SUT's path `model` is on.
    fn of_model(&self, model: &str) -> Option<&RealMount> {
        self.mounts.iter().find(|m| under(model, &m.model))
    }
    /// The real mount holding the real file `real`.
    fn of_real(&self, real: &Path) -> Option<&RealMount> {
        self.mounts.iter().find(|m| real.strip_prefix(&m.fs_root).is_ok_and(|r| under(&format!("/{}", r.display()), &m.model)))
    }

    /// The world ended: remove each per-test directory, or (`keep`) rename it into `kept/`, a
    /// hugetlbfs one listed and emptied; `mounts.yaml` beside the world's evidence says where.
    pub(super) fn end(&self, keep: bool) {
        if self.mounts.is_empty() || self.ended.swap(true, Ordering::AcqRel) {
            return;
        }
        let mut record = String::new();
        let mut done = BTreeSet::new();
        for m in &self.mounts {
            let listing = if keep && m.kind == RealKind::Hugetlbfs {
                empty_listing(&m.fs_root.join(m.model.trim_start_matches('/')))
            } else {
                String::new()
            };
            let kept = keep.then(|| kept_dir(m));
            record.push_str(&format!("{}:\n  real: {}\n  root: {}\n", m.model, m.kind.name(), m.root.display()));
            if let Some(k) = &kept {
                record.push_str(&format!("  kept: {}\n", k.display()));
            }
            if !listing.is_empty() {
                record.push_str(&format!("  removed (pins real huge pages):\n{listing}"));
            }
            if !done.insert(m.test_dir.clone()) {
                continue;
            }
            let _ = fs::remove_dir_all(&m.pending);
            match kept {
                Some(k) => {
                    let _ = replace_into(&m.test_dir, &k);
                }
                None => {
                    let _ = fs::remove_dir_all(&m.test_dir);
                }
            }
            // The process's directory goes with its last world.
            if let Some(p) = m.test_dir.parent() {
                let _ = fs::remove_dir(p);
            }
        }
        if keep && let Some(slug) = self.mounts.first().and_then(|m| m.test_dir.file_name()) {
            let target = kept_root().join(slug);
            let _ = fs::create_dir_all(&target).and_then(|()| fs::write(target.join("mounts.yaml"), record));
        }
    }
}

impl Shared {
    /// The real file of the SUT's path `parts` when it is on a declared real mount.
    pub(super) fn real_mount_file(&self, model: &str, parts: &[&OsStr]) -> Option<PathBuf> {
        let m = self.files().real.get()?.of_model(model)?;
        Some(parts.iter().fold(m.fs_root.clone(), |acc, s| acc.join(s)))
    }
    /// Whether the real file `real` is on a declared real mount.
    pub(super) fn is_real_mount(&self, real: &Path) -> bool {
        self.files().real.get().is_some_and(|r| r.of_real(real).is_some())
    }
    /// The SUT's path of a real file of the world, in RAM or on a real mount.
    pub(super) fn sut_path(&self, real: &Path) -> Option<String> {
        if let Some(rest) = self.files().root.get().and_then(|r| real.strip_prefix(r).ok()) {
            return Some(format!("/{}", rest.display()));
        }
        let m = self.files().real.get()?.of_real(real)?;
        real.strip_prefix(&m.fs_root).ok().map(|r| format!("/{}", r.display()))
    }
    /// A hard link keeping `real`'s inode alive, on its own filesystem.
    pub(super) fn keep_inode(&self, real: &Path) -> io::Result<PathBuf> {
        let crash: &Crash = self.crash()?;
        match self.files().real.get().and_then(|r| r.of_real(real)) {
            Some(m) => crash.keep_in(real, &m.pending),
            None => crash.keep(real),
        }
    }
    /// What a crash does to the real mounts: the roots to restore (ext4's) and the directories
    /// to empty (hugetlbfs's, whose files are RAM).
    pub(super) fn real_crash(&self) -> (Vec<PathBuf>, Vec<PathBuf>) {
        let (mut restored, mut wiped) = (Vec::new(), Vec::new());
        for m in self.files().real.get().map_or(&[][..], |r| &r.mounts[..]) {
            let at = m.fs_root.join(m.model.trim_start_matches('/'));
            match m.kind {
                RealKind::Ext4 => restored.push(at),
                RealKind::Hugetlbfs => wiped.push(at),
            }
        }
        (restored, wiped)
    }
}

impl SimFs {
    /// Ends the declared real mounts: removed on a pass, kept with their listing when `keep`.
    pub(crate) fn end_real(&self, keep: bool) {
        if let Some(r) = self.0.files().real.get() {
            r.end(keep);
        }
    }
}

impl Drop for Shared {
    /// The world's end ends the real mounts (`end_real`); one never ended (a world dropped without
    /// its end) is left where it is, and said so, never removed on a guess.
    #[expect(clippy::print_stderr, reason = "a drop has no caller to return the finding to")]
    fn drop(&mut self) {
        if let Some(r) = self.files().real.get()
            && !r.mounts.is_empty()
            && !r.ended.load(Ordering::Acquire)
        {
            for m in &r.mounts {
                eprintln!("cleantest: the world ended without ending its real mount; left at {}", m.test_dir.display());
            }
        }
    }
}

/// Returns the real `statfs` of `real`, a file on a real mount: the real type, block size and
/// counts (the whole filesystem's).
pub(super) fn real_statfs(real: &Path) -> io::Result<StatFs> {
    statfs_of(real)
}

/// The workspace file and each type's root it names.
fn configured() -> Result<(PathBuf, BTreeMap<String, PathBuf>), WorldError> {
    let manifest = env::var_os("CARGO_MANIFEST_DIR").map_or_else(|| env::current_dir().unwrap_or_default(), PathBuf::from);
    let root = manifest.ancestors().find(|a| a.join("Cargo.lock").is_file()).unwrap_or(&manifest).to_path_buf();
    let config = root.join(".config/cleantest.yaml");
    let text = match fs::read_to_string(&config) {
        Ok(t) => t,
        Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            return Err(WorldError::Io {
                what: format!("real_mounts: {}", config.display()),
                error: e,
            });
        }
    };
    let roots = real_mounts(&text).map_err(|why| refused("real_mounts", format!("{}: {why}", config.display())))?;
    Ok((config, roots))
}

/// Why the workspace file's `real_mounts:` cannot be read; its `Display` is the load error's words.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum ConfigError {
    /// A value on the key's own line that is not a flow map.
    #[error("`real_mounts: {0}` is not a map of a type to a directory")]
    NotAMap(String),
    /// An entry that is not `<type>: <directory>`.
    #[error("`real_mounts:` holds `{0}`, not `<type>: <directory>`")]
    NotAPair(String),
    /// A type other than `ext4` or `hugetlbfs`.
    #[error("`real_mounts.{0}` is no real type: write `ext4` or `hugetlbfs`")]
    UnknownType(String),
    /// A directory that is not absolute.
    #[error("`real_mounts.{kind}` is `{dir}`, not an absolute directory")]
    Relative {
        /// The type.
        kind: String,
        /// The directory as written.
        dir: String,
    },
}

/// Reads `real_mounts:` from the workspace file's text: a block (`  ext4: /mnt/ct-ext4`, one
/// per line) or a flow map (`{ ext4: /mnt/ct-ext4 }`). Every other key is another reader's.
pub(crate) fn real_mounts(text: &str) -> Result<BTreeMap<String, PathBuf>, ConfigError> {
    let mut out = BTreeMap::new();
    let mut lines = text.lines().map(|l| l.split(" #").next().unwrap_or(l).trim_end());
    let Some(head) = lines.find(|l| l.starts_with("real_mounts:")) else { return Ok(out) };
    let rest = head["real_mounts:".len()..].trim();
    let pairs: Vec<String> = if rest.is_empty() {
        lines
            .take_while(|l| l.is_empty() || l.starts_with(' '))
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.trim().to_owned())
            .collect()
    } else {
        let inner = rest.strip_prefix('{').and_then(|r| r.strip_suffix('}')).ok_or_else(|| ConfigError::NotAMap(rest.to_owned()))?;
        inner.split(',').map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect()
    };
    for pair in pairs {
        let (k, v) = pair.split_once(':').ok_or_else(|| ConfigError::NotAPair(pair.clone()))?;
        let (k, v) = (k.trim(), v.trim().trim_matches(['"', '\'']));
        if !["ext4", "hugetlbfs"].contains(&k) {
            return Err(ConfigError::UnknownType(k.to_owned()));
        }
        if !Path::new(v).is_absolute() {
            return Err(ConfigError::Relative {
                kind: k.to_owned(),
                dir: v.to_owned(),
            });
        }
        out.insert(k.to_owned(), PathBuf::from(v));
    }
    Ok(out)
}

/// Why a type's root cannot hold a test's real mount; its `Display` is the load error's words
/// after the declared path.
#[derive(Debug, Error)]
pub(crate) enum ProbeError {
    /// The root cannot be read (it is missing, or a parent is not searchable).
    #[error("real_mounts.{kind} is {}, which cannot be read: {error}", root.display())]
    Unreadable {
        /// The type.
        kind: &'static str,
        /// The root.
        root: PathBuf,
        /// What `stat` said.
        error: io::Error,
    },
    /// The root is not a directory, or its name holds a NUL byte.
    #[error("real_mounts.{kind} is {}, which is not a directory", root.display())]
    NotADirectory {
        /// The type.
        kind: &'static str,
        /// The root.
        root: PathBuf,
    },
    /// This user cannot write the root.
    #[error("real_mounts.{kind} is {}, which this user cannot write: {error}", root.display())]
    NotWritable {
        /// The type.
        kind: &'static str,
        /// The root.
        root: PathBuf,
        /// What `access(W_OK)` said.
        error: io::Error,
    },
    /// The root is another filesystem.
    #[error("real_mounts.{kind} is {}, which is {found} (f_type {magic:#x}), not {kind}", root.display())]
    WrongType {
        /// The type.
        kind: &'static str,
        /// The root.
        root: PathBuf,
        /// The filesystem it is on, by name.
        found: &'static str,
        /// Its `f_type`.
        magic: u64,
    },
    /// A hugetlbfs whose page size the machine's pool has none of free.
    #[error("real_mounts.{kind} is {}, a hugetlbfs of {kib} KiB pages, and the machine's pool has no free page of that size ({pool})", root.display())]
    NoFreePage {
        /// The type.
        kind: &'static str,
        /// The root.
        root: PathBuf,
        /// The mount's page size, in KiB.
        kib: u64,
        /// The pool's `free_hugepages` file.
        pool: String,
    },
}

/// Checks a type's root: it exists, is a directory this user can write, is that type, and, for
/// hugetlbfs, its pool has a free page of the mount's size.
fn probe(kind: RealKind, root: &Path) -> Result<(), ProbeError> {
    let name = kind.name();
    let unreadable = |error| ProbeError::Unreadable {
        kind: name,
        root: root.to_path_buf(),
        error,
    };
    let m = fs::metadata(root).map_err(unreadable)?;
    let c = CString::new(root.as_os_str().as_encoded_bytes())
        .ok()
        .filter(|_| m.is_dir())
        .ok_or_else(|| ProbeError::NotADirectory { kind: name, root: root.to_path_buf() })?;
    // SAFETY: `c` is a NUL-terminated path that outlives the call; `access` reads it only.
    if unsafe { libc::access(c.as_ptr(), libc::W_OK) } != 0 {
        return Err(ProbeError::NotWritable {
            kind: name,
            root: root.to_path_buf(),
            error: io::Error::last_os_error(),
        });
    }
    let s = statfs_of(root).map_err(unreadable)?;
    if s.fs_type != kind.magic() {
        return Err(ProbeError::WrongType {
            kind: name,
            root: root.to_path_buf(),
            found: fs_name(s.fs_type),
            magic: s.fs_type,
        });
    }
    if kind == RealKind::Hugetlbfs {
        let kib = s.block_size / 1024;
        let pool = format!("/sys/kernel/mm/hugepages/hugepages-{kib}kB/free_hugepages");
        let free: u64 = fs::read_to_string(&pool).ok().and_then(|t| t.trim().parse().ok()).unwrap_or(0);
        if free == 0 {
            return Err(ProbeError::NoFreePage {
                kind: name,
                root: root.to_path_buf(),
                kib,
                pool,
            });
        }
    }
    Ok(())
}

/// A filesystem's name by its magic, for a refusal.
fn fs_name(magic: u64) -> &'static str {
    match magic {
        EXT4_MAGIC => "ext4",
        HUGETLBFS_MAGIC => "hugetlbfs",
        0x0102_1994 => "tmpfs",
        0x5846_5342 => "xfs",
        0x9123_683E => "btrfs",
        0x6969 => "nfs",
        0x2FC1_2FC1 => "zfs",
        0x794C_7630 => "overlayfs",
        _ => "another filesystem",
    }
}

/// The world's directory below its base: from `cleantest-<uid>` to `fs`.
fn relative(world_fs: &Path) -> Option<PathBuf> {
    let parts: Vec<_> = world_fs.components().collect();
    let at = parts.iter().position(|c| c.as_os_str().to_string_lossy().starts_with("cleantest-"))?;
    Some(parts[at..].iter().collect())
}

/// Makes `<root>/<rel>`'s directories mode 0700, checking the user's own (`cleantest-<uid>`)
/// as the run root is checked; returns `<root>/cleantest-<uid>/<pid>-…/<slug>-<n>`, emptied of a
/// previous run's.
fn owned_dirs(root: &Path, rel: &Path) -> io::Result<PathBuf> {
    let mut c = rel.components();
    let user = root.join(c.next().ok_or(io::ErrorKind::InvalidInput)?);
    dir_0700(&user)?;
    // SAFETY: `getuid` has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    let m = fs::symlink_metadata(&user)?;
    if !m.file_type().is_dir() || m.uid() != uid || m.mode() & 0o777 != 0o700 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is not a directory this user (uid {uid}) owns with mode 700 (uid {}, mode {:o}): remove it and run again",
                user.display(),
                m.uid(),
                m.mode() & 0o7777
            ),
        ));
    }
    let test_dir = c.take(2).fold(user, |acc, s| acc.join(s));
    let _ = fs::remove_dir_all(&test_dir);
    dir_0700(&test_dir)?;
    Ok(test_dir)
}

/// Makes `p` and its missing parents, mode 0700.
fn dir_0700(p: &Path) -> io::Result<()> {
    DirBuilder::new().recursive(true).mode(0o700).create(p)
}

/// `<root>/cleantest-<uid>/kept/<slug>-<n>`.
fn kept_dir(m: &RealMount) -> PathBuf {
    let user = m.test_dir.parent().and_then(Path::parent).map_or_else(|| m.root.clone(), Path::to_path_buf);
    user.join("kept").join(m.test_dir.file_name().unwrap_or_default())
}

/// Renames `dir` to `to`, replacing a previous one in three steps (`rename(2)` onto a
/// non-empty directory fails): the old aside, the new in, the old removed.
fn replace_into(dir: &Path, to: &Path) -> io::Result<()> {
    if let Some(p) = to.parent() {
        dir_0700(p)?;
    }
    let aside = to.with_file_name(format!("{}.old-{}", to.file_name().unwrap_or_default().to_string_lossy(), process::id()));
    let had = fs::rename(to, &aside).is_ok();
    fs::rename(dir, to)?;
    if had {
        fs::remove_dir_all(&aside)?;
    }
    Ok(())
}

/// Lists every file under `dir` (name, size, inode), one YAML item per line, and removes it.
fn empty_listing(dir: &Path) -> String {
    let mut out = String::new();
    let mut todo = vec_of(dir);
    while let Some(p) = todo.pop() {
        let Ok(m) = fs::symlink_metadata(&p) else { continue };
        if m.is_dir() {
            todo.extend(vec_of(&p));
            continue;
        }
        out.push_str(&format!("    - {{ name: {}, size: {}, inode: {} }}\n", p.display(), m.len(), m.ino()));
        let _ = fs::remove_file(&p);
    }
    out
}

fn vec_of(dir: &Path) -> Vec<PathBuf> {
    fs::read_dir(dir).map(|r| r.flatten().map(|e| e.path()).collect()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use std::{borrow::ToOwned, collections::BTreeMap, path::PathBuf, string::ToString};

    use super::{RealKind, probe, real_mounts};

    #[test]
    fn real_mounts_reads_a_block_or_a_flow_map_and_refuses_a_stranger() {
        let text = "runner:\n  default: docker\nreal_mounts:            # where they are\n  ext4: /mnt/ct-ext4   # an ext4\n  hugetlbfs: \"/mnt/ct-huge\"\nhosts: {}\n";
        let want = BTreeMap::from([("ext4".to_owned(), PathBuf::from("/mnt/ct-ext4")), ("hugetlbfs".to_owned(), PathBuf::from("/mnt/ct-huge"))]);
        assert_eq!(real_mounts(text), Ok(want));
        assert_eq!(real_mounts("real_mounts: { ext4: /e }\n").map(|m| m.len()), Ok(1));
        assert_eq!(real_mounts("runner: {}\n").map(|m| m.len()), Ok(0));
        let refused = |t: &str| real_mounts(t).map_err(|e| e.to_string());
        assert_eq!(refused("real_mounts: { xfs: /x }\n"), Err("`real_mounts.xfs` is no real type: write `ext4` or `hugetlbfs`".to_owned()));
        assert_eq!(refused("real_mounts:\n  ext4: mnt\n"), Err("`real_mounts.ext4` is `mnt`, not an absolute directory".to_owned()));
    }

    #[test]
    #[cfg_attr(miri, ignore = "probes a real filesystem")]
    fn a_root_of_another_type_is_refused_naming_its_type() {
        let refused = |k, r: &str| probe(k, r.as_ref()).map_err(|e| e.to_string());
        assert_eq!(
            refused(RealKind::Ext4, "/dev/shm"),
            Err("real_mounts.ext4 is /dev/shm, which is tmpfs (f_type 0x1021994), not ext4".to_owned())
        );
        let missing = refused(RealKind::Hugetlbfs, "/no/such/root").unwrap_err();
        assert!(missing.starts_with("real_mounts.hugetlbfs is /no/such/root, which cannot be read"), "{missing}");
    }
}
