//! `SimFs`: a test's ordinary files, real files in the world's own directory.
//!
//! A path the SUT names lives at `<the world's directory>/fs/<path>`: a real file in RAM,
//! usable by third-party code through `real_path`, kept on failure. `/dev/shm` is the model
//! tmpfs mount every machine has, and a declared `world.host.mounts` entry another: their files
//! are real files under `<world>/fs/`, as ordinary files are; a hugetlbfs mount's files are the
//! host model's huge-page objects. The rest of `/proc`, `/sys` and `/dev` are views of the
//! machine (its kernel, NUMA nodes, page pools and devices), answered from the host model
//! (`project`), never from the real machine. Every durability point and namespace operation is
//! reported to the crash model (`crash`).
//!
//! What a filesystem says about itself is the model's, the same on every host: every file of
//! the world is on one model tmpfs (`statfs`, `fstatfs` and `statx`'s device and mount ids),
//! whichever base the world's directory fell back to; a declared real mount (`real.rs`) is the
//! real filesystem's, in RAM nowhere.

use core::{ffi::CStr, fmt, ops::Range, panic::Location};
use std::{
    borrow::ToOwned,
    format,
    fs::{self, OpenOptions},
    io,
    os::{
        fd::{AsFd, BorrowedFd},
        unix::fs::FileExt as _,
    },
    path::{Path, PathBuf},
    string::{String, ToString},
    sync::{Arc, OnceLock},
    time::Duration,
    vec,
    vec::Vec,
};

use thiserror::Error;

mod abort;
pub(crate) mod crash;
mod decl;
mod device;
mod handles;
mod locks;
mod mounts;
mod project;
mod real;
mod resource;
mod ring_io;
mod stamps;
mod torn;
mod transfer;
mod volume;
mod writeback;

pub(crate) use self::decl::FsDecl;
pub(crate) use self::project::{is_view, model_path, parts};
pub use self::resource::{SimDir, SimFile};
pub(crate) use self::ring_io::{RingFiles, RingIo};
use self::{
    abort::Synced,
    crash::{Crash, NameOp, split},
};
use worldports::{
    AsDescriptor, DirEntry, FallocateFlags, FileHandle, FileTimes, FlockOp, Fs, Metadata, OfdLock, OpenOptions as WorldOpenOptions, Reach, RenameFlags, StatFlags, StatFs, Statx, StatxMask,
    UnlinkFlags, XattrFlags,
};

use cleantest_process::kernel::{self as sys, OfdCommand, fd_path, read_dir_of};
use worldports_host::{Kernel as _, Linux};

use super::{Process, WorldError, alloc_depth::WorldCall, error::refused, machine::Hold, site};

/// The model tmpfs every file of the world is on, the same on every host: `TMPFS_MAGIC`, 4 KiB
/// blocks, 256 MiB, all free (a world does not declare its size).
pub(crate) const MODEL_STATFS: StatFs = StatFs {
    fs_type: 0x0102_1994,
    block_size: 4096,
    blocks: 65_536,
    blocks_free: 65_536,
};
/// The model mount's device number, `0:30`, as `statx` answers it.
pub(crate) const MODEL_DEV: (u32, u32) = (0, 30);
/// The model mount's reusable id (`STATX_MNT_ID`).
pub(crate) const MODEL_MNT_ID: u64 = 30;
/// The model mount's unique id (`STATX_MNT_ID_UNIQUE`): at least 2³¹, as the kernel's are.
pub(crate) const MODEL_MNT_ID_UNIQUE: u64 = (1 << 31) + 30;

/// Where a path the SUT names lives.
enum Mapped {
    /// A real file of the world (`<world>/fs/<path>`).
    File(PathBuf),
    /// A view of the machine, by the model's path (`/proc/self/status`).
    View(String),
}

/// Why a path the SUT names has no real file.
#[derive(Debug, Error)]
enum NoFile {
    /// The world's directory cannot be made.
    #[error("the world's directory: {0}")]
    Root(io::Error),
    /// The test has ended: the world no longer answers.
    #[error("{AFTER_END}")]
    AfterEnd,
    /// A view of the machine, which has no real file.
    #[error("`{0}` is a view of the machine, declared under `world.host`")]
    View(String),
}

impl Mapped {
    /// Returns the real file, or [`NoFile::View`] for a view of the machine.
    fn file(self) -> Result<PathBuf, NoFile> {
        match self {
            Self::File(p) => Ok(p),
            Self::View(m) => Err(NoFile::View(m)),
        }
    }
}

/// A machine's files: where they are, and what a crash of it would leave of them.
#[derive(Default)]
pub(crate) struct Files {
    root: OnceLock<PathBuf>,
    crash: OnceLock<Crash>,
    /// The declared real mounts, set at the build.
    real: OnceLock<real::RealMounts>,
}

/// One process's way to its machine's files.
struct Shared {
    process: Arc<Process>,
}

/// A test's files: ordinary files are real files in the world's directory; faults and the
/// journal are applied on the way.
#[derive(Clone)]
pub struct SimFs(Arc<Shared>);
impl fmt::Debug for SimFs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimFs").field("root", &self.0.files().root.get()).finish_non_exhaustive()
    }
}

impl SimFs {
    /// Returns the world's files, with the ones `decl` declares written now.
    pub(crate) fn new(decl: FsDecl, process: Arc<Process>) -> Result<Self, WorldError> {
        decl.check()?;
        let fs = Self(Arc::new(Shared { process }));
        if !cfg!(miri) || !decl.files.is_empty() || !decl.mounts.is_empty() {
            let root = fs.0.root().map_err(|error| WorldError::Io {
                what: "world: the world's directory".to_owned(),
                error,
            })?;
            let _ = fs.0.files().real.set(real::RealMounts::build(&decl.mounts, root)?);
        }
        fs.0.build_volumes().map_err(|error| WorldError::Io {
            what: "world.host: the block devices' nodes and the directories of the mounts on them".to_owned(),
            error,
        })?;
        for (p, text) in decl.files {
            let at = || format!("world.fs.files: `{p}`");
            let real = fs.0.map(Path::new(&p)).and_then(Mapped::file).map_err(|e| refused("world.fs.files", format!("`{p}`: {e}")))?;
            let made = real.parent().map_or(Ok(()), fs::create_dir_all).and_then(|()| fs::write(&real, text));
            made.map_err(|error| WorldError::Io { what: at(), error })?;
            // A declared file is dated by the world's clock, as one the SUT writes is.
            if let Ok(f) = OpenOptions::new().write(true).open(&real) {
                fs.0.stamp(f.as_fd(), true);
            }
            // A declared file is on the disk from the start.
            fs.0.crash().and_then(|c| c.start(&real)).map_err(|error| WorldError::Io {
                what: format!("{}: the crash model", at()),
                error,
            })?;
        }
        for p in decl.dirs {
            let real = fs.0.map(Path::new(&p)).and_then(Mapped::file).map_err(|e| refused("world.fs.dirs", format!("`{p}`: {e}")))?;
            fs::create_dir_all(&real).map_err(|error| WorldError::Io {
                what: format!("world.fs.dirs: `{p}`"),
                error,
            })?;
        }
        Ok(fs)
    }
    /// The files of `process`'s machine, as that process reaches them.
    pub(crate) fn of_process(process: Arc<Process>) -> Self {
        Self(Arc::new(Shared { process }))
    }
}

impl Shared {
    fn files(&self) -> &Files {
        &self.process.machine.files
    }
    /// `fs/` in the world's directory, made on first use.
    fn root(&self) -> io::Result<&Path> {
        if let Some(r) = self.files().root.get() {
            return Ok(r);
        }
        let r = self.process.machine.run()?.join("fs");
        // The model tmpfs mount every machine has: its mount point exists, empty.
        fs::create_dir_all(r.join("dev/shm"))?;
        Ok(self.files().root.get_or_init(|| r))
    }
    /// The real path of `p`, or why it is declined (`/proc`, `/sys`, `/dev`).
    fn map(&self, p: &Path) -> Result<Mapped, NoFile> {
        let parts = parts(p);
        let model = model_path(&parts);
        if let Some(real) = self.real_mount_file(&model, &parts) {
            return Ok(Mapped::File(real));
        }
        if is_view(&parts) && !self.is_mounted(&model) && !self.is_device_path(&model) {
            return Ok(Mapped::View(model));
        }
        let root = self.root().map_err(NoFile::Root)?;
        Ok(Mapped::File(parts.iter().fold(root.to_path_buf(), |acc, s| acc.join(s))))
    }
    /// Whether `model` is on a model mount (`/dev/shm`, a declared `world.host.mounts` entry).
    fn is_mounted(&self, model: &str) -> bool {
        model == "/dev/shm" || model.starts_with("/dev/shm/") || self.process.machine.host.lock().mount_point(model).is_some_and(|m| m != "/")
    }
    /// The crash model, made on first use.
    fn crash(&self) -> io::Result<&Crash> {
        if let Some(c) = self.files().crash.get() {
            return Ok(c);
        }
        let torn = self.process.machine.host.lock().machine.spec().crash.torn;
        let c = Crash::new(self.process.machine.run()?.join("crash"), torn);
        Ok(self.files().crash.get_or_init(|| c))
    }
    /// Records a namespace operation's intent before its real call; a failure to record fails
    /// the call (the world cannot promise the crash model's answer without it).
    fn intend(&self, op: &NameOp) -> io::Result<()> {
        self.crash()?.intend(op)
    }
    /// The intent of creating `real` (and each missing directory above it, `all`), if absent.
    fn intend_create(&self, real: &Path, all: bool) -> io::Result<()> {
        let mut missing = vec![];
        let mut p = real.to_path_buf();
        while p.symlink_metadata().is_err() {
            missing.push(p.clone());
            if !all || !p.pop() {
                break;
            }
        }
        for m in missing.iter().rev() {
            let (dir, name) = split(m);
            self.intend(&NameOp::Create { dir, name })?;
        }
        Ok(())
    }
    /// The intent of removing `real` (a file's inode kept in `pending/`).
    fn intend_remove(&self, real: &Path, dir: bool) -> io::Result<()> {
        let keep = if dir || real.symlink_metadata().is_err() { None } else { Some(self.keep_inode(real)?) };
        let (d, name) = split(real);
        self.intend(&NameOp::Remove { dir: d, name, keep })
    }
    /// A durability point on descriptor `fd` (a file of the world): its image recorded.
    fn durable(&self, fd: BorrowedFd<'_>, range: Option<Range<u64>>) -> io::Result<()> {
        if !fs::read_link(fd_path(fd)).is_ok_and(|r| self.sut_path(&r).is_some()) {
            return Ok(());
        }
        // The descriptor's own link, which opens the file even when it has no name left.
        self.crash()?.durable(&fd_path(fd), range)
    }
    /// The real path of `p` for `call`; a path the world declines is recorded in the world and
    /// fails the test.
    /// While the thread is already panicking a declined path is recorded and answers `EPERM`.
    #[track_caller]
    fn real(&self, call: &str, p: &Path) -> io::Result<PathBuf> {
        let site = Location::caller();
        let mapped = if self.process.journal.is_closed() { Err(NoFile::AfterEnd) } else { self.map(p) };
        match mapped {
            Ok(Mapped::File(real)) => Ok(real),
            Ok(Mapped::View(model)) => self.view(&model),
            Err(e) => {
                let msg = self.process.journal.decline("fs", format!("{call} {}", p.display()), e.to_string(), site);
                super::os::declined_panic(msg);
                Err(io::Error::from_raw_os_error(libc::EPERM))
            }
        }
    }
    /// The model's path of `p` when it is a view of the machine (a write goes to the model).
    fn view_of(&self, p: &Path) -> Option<String> {
        match self.map(p) {
            Ok(Mapped::View(m)) => Some(m),
            _ => None,
        }
    }
    /// A fault declared for the call `fs.<call>` on `p`, now: the errno it gives, journaled.
    fn fault(&self, call: &str, p: &Path) -> io::Result<()> {
        self.fault_flags(call, p, None)
    }
    /// The fault for a call whose `flags` a condition reads (`flock`'s operation).
    fn fault_flags(&self, call: &str, p: &Path, flags: Option<i32>) -> io::Result<()> {
        self.refuse_aborted(call, p)?;
        let since: Duration = self.process.machine.since_run_began();
        let entry = format!("fs.{call}");
        self.process.arrive(&entry, site::current(), Some(p));
        if let Some(f) = self.process.machine.faults.fire(&self.process.name, &entry, site::current(), Some(p), since, flags) {
            self.process.journal.record_text("fs", call, format!("{} {}", p.display(), f.errno_name));
            return Err(io::Error::from_raw_os_error(f.errno));
        }
        Ok(())
    }
    /// The path the SUT names for descriptor `fd`: its file's path under the world's root, or
    /// the kernel's name for a descriptor outside the world (`/memfd:x (deleted)`).
    fn label(&self, fd: BorrowedFd<'_>) -> String {
        let Ok(real) = fs::read_link(fd_path(fd)) else { return "fd".to_owned() };
        self.sut_path(&real).unwrap_or_else(|| real.display().to_string())
    }
    /// Whether descriptor `fd` is a file of the world (so its filesystem is the model's).
    fn is_ours(&self, fd: BorrowedFd<'_>) -> bool {
        fs::read_link(fd_path(fd)).is_ok_and(|r| self.files().root.get().is_some_and(|root| r.starts_with(root)))
    }
    /// One call on descriptor `fd`: the fault, then the journal line; the label.
    #[track_caller]
    fn enter_fd(&self, call: &str, fd: BorrowedFd<'_>, detail: impl FnOnce(&str) -> String) -> io::Result<String> {
        self.enter_fd_flags(call, fd, None, detail)
    }
    /// One call on descriptor `fd` whose `flags` a fault's condition reads.
    #[track_caller]
    fn enter_fd_flags(&self, call: &str, fd: BorrowedFd<'_>, flags: Option<i32>, detail: impl FnOnce(&str) -> String) -> io::Result<String> {
        let label = self.label(fd);
        if self.process.journal.is_closed() {
            let msg = self.process.journal.decline("fs", format!("{call} {label}"), AFTER_END.to_owned(), Location::caller());
            super::os::declined_panic(msg);
            return Err(io::Error::from_raw_os_error(libc::EPERM));
        }
        self.fault_flags(call, Path::new(&label), flags)?;
        self.process.journal.record_text("fs", call, detail(&label));
        Ok(label)
    }
    /// One call on `p`: the decline, the fault, then the journal line.
    #[track_caller]
    fn enter(&self, call: &str, p: &Path, detail: impl FnOnce() -> String) -> io::Result<PathBuf> {
        let real = self.real(call, p)?;
        self.fault(call, p)?;
        self.process.journal.record_text("fs", call, detail());
        Ok(real)
    }
}

/// Why a call on a world that has ended is declined.
pub(crate) const AFTER_END: &str = "the test's world ended with its test: a thread or task the SUT left running made this call after the test's end";

/// Up to 40 characters of `b`, quoted.
fn short(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b);
    let mut t: String = s.chars().take(40).collect();
    if s.chars().count() > 40 {
        t.push('…');
    }
    format!("{t:?}")
}

impl Fs for SimFs {
    type File = SimFile;
    type Dir = SimDir;
    fn reach(&self) -> Reach {
        // The files are real ones, under the world's own directory.
        Reach::REAL
    }
    #[track_caller]
    fn open(&self, path: impl AsRef<Path>, opts: &WorldOpenOptions) -> io::Result<SimFile> {
        let _world = WorldCall::enter();
        let path = path.as_ref();
        let opts = &self.0.open_options(path, opts);
        self.0.refuse_aborted_open("open", path, opts)?;
        let truncate = opts.is_truncate();
        let opts = &OpenOptions::from(opts);
        let real = self.0.enter("open", path, || path.display().to_string())?;
        self.0.opened_file(self.0.open_real(path.to_path_buf(), &real, opts)?, truncate)
    }
    #[track_caller]
    fn read(&self, path: impl AsRef<Path>) -> io::Result<Vec<u8>> {
        let _world = WorldCall::enter();
        let path = path.as_ref();
        fs::read(self.0.enter("read", path, || path.display().to_string())?)
    }
    #[track_caller]
    fn read_to_string(&self, path: impl AsRef<Path>) -> io::Result<String> {
        let _world = WorldCall::enter();
        let path = path.as_ref();
        fs::read_to_string(self.0.enter("read_to_string", path, || path.display().to_string())?)
    }
    #[track_caller]
    fn write(&self, path: impl AsRef<Path>, bytes: impl AsRef<[u8]>) -> io::Result<()> {
        let _world = WorldCall::enter();
        let (path, bytes) = (path.as_ref(), bytes.as_ref());
        let real = self.0.enter("write", path, || format!("{} {}", path.display(), short(bytes)))?;
        if let Some(model) = self.0.view_of(path) {
            return self.0.write_view(&model, bytes).map(drop);
        }
        if let Some(written) = self.0.write_device(path, &real, bytes) {
            return written;
        }
        self.0.intend_create(&real, false)?;
        fs::write(&real, bytes)?;
        // Truncated, then every page it holds rewritten: none of it is lost. Opened for writing,
        // so the file can be stamped with the world's time.
        if let Ok(f) = OpenOptions::new().write(true).open(&real) {
            self.0.truncated(f.as_fd(), 0)?;
            self.0.wrote(f.as_fd(), 0..bytes.len() as u64, false)?;
        }
        Ok(())
    }
    #[track_caller]
    fn read_dir(&self, path: impl AsRef<Path>) -> io::Result<Vec<DirEntry>> {
        let _world = WorldCall::enter();
        let path = path.as_ref();
        read_dir_of(&self.0.enter("read_dir", path, || path.display().to_string())?)
    }
    #[track_caller]
    fn metadata(&self, path: impl AsRef<Path>) -> io::Result<Metadata> {
        let _world = WorldCall::enter();
        let path = path.as_ref();
        let real = self.0.enter("metadata", path, || path.display().to_string())?;
        fs::metadata(&real).map(|m| self.0.metadata_on(&real, Metadata::from(&m)))
    }
    #[track_caller]
    fn statfs(&self, path: impl AsRef<Path>) -> io::Result<StatFs> {
        let _world = WorldCall::enter();
        let path = path.as_ref();
        let real = self.0.enter("statfs", path, || path.display().to_string())?;
        fs::symlink_metadata(&real)?;
        if self.0.is_real_mount(&real) {
            return real::real_statfs(&real);
        }
        Ok(self.0.statfs_of(&real))
    }
    #[track_caller]
    fn sync_all(&self, file: &impl AsDescriptor<Self>) -> io::Result<()> {
        let _world = WorldCall::enter();
        let file = file.as_descriptor().fd()?;
        if self.0.sync_point("sync_all", file.as_fd())? == Synced::Nothing {
            return Ok(());
        }
        sys::sync(file.as_fd(), false)?;
        self.0.durable(file.as_fd(), None)
    }
    #[track_caller]
    fn sync_data(&self, file: &impl AsDescriptor<Self>) -> io::Result<()> {
        let _world = WorldCall::enter();
        let file = file.as_descriptor().fd()?;
        if self.0.sync_point("sync_data", file.as_fd())? == Synced::Nothing {
            return Ok(());
        }
        sys::sync(file.as_fd(), true)?;
        self.0.durable(file.as_fd(), None)
    }
    #[track_caller]
    fn create_dir_all(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let _world = WorldCall::enter();
        let path = path.as_ref();
        let real = self.0.enter("create_dir_all", path, || path.display().to_string())?;
        self.0.intend_create(&real, true)?;
        fs::create_dir_all(real)
    }
    #[track_caller]
    fn remove_file(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let _world = WorldCall::enter();
        let path = path.as_ref();
        let real = self.0.enter("remove_file", path, || path.display().to_string())?;
        self.0.intend_remove(&real, false)?;
        self.0.unname(&real);
        fs::remove_file(real)
    }
    #[track_caller]
    fn rename(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        let _world = WorldCall::enter();
        let (from, to) = (from.as_ref(), to.as_ref());
        let b = self.0.real("rename", to)?;
        let a = self.0.enter("rename", from, || format!("{} {}", from.display(), to.display()))?;
        let keep = if b.is_file() { Some(self.0.keep_inode(&b)?) } else { None };
        self.0.intend(&NameOp::Rename { from: a.clone(), to: b.clone(), keep })?;
        fs::rename(a, b)
    }
    #[track_caller]
    fn real_path(&self, path: impl AsRef<Path>) -> Option<PathBuf> {
        let _world = WorldCall::enter();
        let path = path.as_ref();
        // Refused (and panicking) unless already panicking: then no real path.
        self.0.real("real_path", path).ok()
    }
    #[track_caller]
    fn read_link(&self, path: impl AsRef<Path>) -> io::Result<PathBuf> {
        let _world = WorldCall::enter();
        let path = path.as_ref();
        let target = fs::read_link(self.0.enter("read_link", path, || path.display().to_string())?)?;
        // A link the world made to one of its own files answers the SUT's path.
        Ok(self.0.sut_path(&target).map_or(target, PathBuf::from))
    }
    #[track_caller]
    fn symlink_metadata(&self, path: impl AsRef<Path>) -> io::Result<Metadata> {
        let _world = WorldCall::enter();
        let path = path.as_ref();
        fs::symlink_metadata(self.0.enter("symlink_metadata", path, || path.display().to_string())?).map(|m| Metadata::from(&m))
    }
    #[track_caller]
    fn hard_link(&self, from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
        let _world = WorldCall::enter();
        let (from, to) = (from.as_ref(), to.as_ref());
        let b = self.0.real("hard_link", to)?;
        let a = self.0.enter("hard_link", from, || format!("{} {}", from.display(), to.display()))?;
        self.0.intend_create(&b, false)?;
        fs::hard_link(a, b)
    }
    #[track_caller]
    fn remove_dir(&self, path: impl AsRef<Path>) -> io::Result<()> {
        let _world = WorldCall::enter();
        let path = path.as_ref();
        let real = self.0.enter("remove_dir", path, || path.display().to_string())?;
        self.0.intend_remove(&real, true)?;
        fs::remove_dir(real)
    }
    #[track_caller]
    fn open_dir(&self, path: impl AsRef<Path>) -> io::Result<SimDir> {
        let _world = WorldCall::enter();
        let path = path.as_ref();
        let fd = sys::open_dir(&self.0.enter("open_dir", path, || path.display().to_string())?)?;
        Ok(SimDir {
            _hold: Hold::new(&self.0.process, fd.as_fd(), format!("directory {}", path.display())),
            fd,
            path: path.to_path_buf(),
            fs: Arc::clone(&self.0),
        })
    }
    #[track_caller]
    fn open_at(&self, dir: &SimDir, name: impl AsRef<Path>, opts: &WorldOpenOptions) -> io::Result<SimFile> {
        let _world = WorldCall::enter();
        let path = dir.path.join(name);
        self.0.refuse_aborted_open("open_at", &path, opts)?;
        let truncate = opts.is_truncate();
        let opts = &OpenOptions::from(opts);
        let real = self.0.enter("open_at", &path, || path.display().to_string())?;
        self.0.opened_file(self.0.open_real(path, &real, opts)?, truncate)
    }
    #[track_caller]
    fn link_at(&self, from: &impl AsDescriptor<Self>, dir: &SimDir, name: impl AsRef<Path>) -> io::Result<()> {
        let _world = WorldCall::enter();
        let from = from.as_descriptor().fd()?;
        let path = dir.path.join(name);
        let label = self.0.label(from.as_fd());
        let real = self.0.enter("link_at", &path, || format!("{label} {}", path.display()))?;
        self.0.intend_create(&real, false)?;
        sys::link_fd(from.as_fd(), &real)
    }
    #[track_caller]
    fn unlink_at(&self, dir: &SimDir, name: impl AsRef<Path>, flags: UnlinkFlags) -> io::Result<()> {
        let _world = WorldCall::enter();
        let path = dir.path.join(name);
        let real = self.0.enter("unlink_at", &path, || path.display().to_string())?;
        self.0.intend_remove(&real, flags.contains(UnlinkFlags::REMOVE_DIR))?;
        if !flags.contains(UnlinkFlags::REMOVE_DIR) {
            self.0.unname(&real);
        }
        if flags.contains(UnlinkFlags::REMOVE_DIR) { fs::remove_dir(real) } else { fs::remove_file(real) }
    }
    /// `NOREPLACE` is the kernel's own; `EXCHANGE` is `Unsupported`, since what a crash keeps of
    /// one is not modelled.
    #[track_caller]
    fn rename_at(&self, from_dir: &SimDir, from: impl AsRef<Path>, to_dir: &SimDir, to: impl AsRef<Path>, flags: RenameFlags) -> io::Result<()> {
        let _world = WorldCall::enter();
        let (from, to) = (from_dir.path.join(from), to_dir.path.join(to));
        let b = self.0.real("rename_at", &to)?;
        let a = self.0.enter("rename_at", &from, || format!("{} {} {flags:?}", from.display(), to.display()))?;
        if flags.contains(RenameFlags::EXCHANGE) {
            return Err(io::Error::from(io::ErrorKind::Unsupported));
        }
        if flags.contains(RenameFlags::NOREPLACE) && fs::symlink_metadata(&b).is_ok() {
            return Err(io::Error::from_raw_os_error(libc::EEXIST));
        }
        let keep = if b.is_file() { Some(self.0.keep_inode(&b)?) } else { None };
        self.0.intend(&NameOp::Rename { from: a.clone(), to: b.clone(), keep })?;
        // Both paths are absolute, so neither directory's descriptor is used.
        Linux.renameat2(from_dir.as_fd(), &a, to_dir.as_fd(), &b, flags)
    }
    #[track_caller]
    fn stat_at(&self, dir: &SimDir, name: impl AsRef<Path>, flags: StatFlags) -> io::Result<Metadata> {
        let _world = WorldCall::enter();
        let name = name.as_ref();
        if name.as_os_str().is_empty() && flags.contains(StatFlags::EMPTY_PATH) {
            return self.fstat(dir);
        }
        let path = dir.path.join(name);
        let real = self.0.enter("stat_at", &path, || path.display().to_string())?;
        let m = if flags.contains(StatFlags::SYMLINK_NOFOLLOW) {
            fs::symlink_metadata(&real)
        } else {
            fs::metadata(&real)
        };
        m.map(|m| self.0.metadata_on(&real, Metadata::from(&m)))
    }
    #[track_caller]
    fn fstat(&self, fd: &impl AsDescriptor<Self>) -> io::Result<Metadata> {
        let _world = WorldCall::enter();
        let fd = fd.as_descriptor().fd()?;
        self.0.enter_fd("fstat", fd.as_fd(), str::to_owned)?;
        let m = sys::fstat(fd.as_fd())?;
        Ok(fs::read_link(fd_path(fd.as_fd())).map_or(m, |real| self.0.metadata_on(&real, m)))
    }
    #[track_caller]
    fn fstatfs(&self, fd: &impl AsDescriptor<Self>) -> io::Result<StatFs> {
        let _world = WorldCall::enter();
        let fd = fd.as_descriptor().fd()?;
        self.0.enter_fd("fstatfs", fd.as_fd(), str::to_owned)?;
        if self.0.is_ours(fd.as_fd()) {
            Ok(self.0.statfs_of(&fs::read_link(fd_path(fd.as_fd()))?))
        } else {
            sys::fstatfs(fd.as_fd())
        }
    }
    #[track_caller]
    fn statx(&self, fd: &impl AsDescriptor<Self>, mask: StatxMask) -> io::Result<Statx> {
        let _world = WorldCall::enter();
        let fd = fd.as_descriptor().fd()?;
        self.0.enter_fd("statx", fd.as_fd(), str::to_owned)?;
        let s = sys::statx(fd.as_fd(), mask)?;
        Ok(if self.0.is_ours(fd.as_fd()) { self.0.statx_on(fd.as_fd(), mask, s) } else { s })
    }
    /// A read at an offset: the file's cursor stays where it is. A point a fault may fire on.
    #[track_caller]
    fn read_at(&self, file: &SimFile, buf: &mut [u8], at: u64) -> io::Result<usize> {
        let _world = WorldCall::enter();
        self.0.fault("read_at", &file.path)?;
        file.aligned(buf.as_ptr().addr(), buf.len(), Some(at))?;
        file.f.read_at(buf, at)
    }
    /// A write at an offset, journaled as a file's write is; the crash model takes its span.
    #[track_caller]
    fn write_at(&self, file: &SimFile, buf: &[u8], at: u64) -> io::Result<usize> {
        let _world = WorldCall::enter();
        self.0.fault("write_at", &file.path)?;
        self.0.process.journal.record_text("fs", "write_at", format!("{} {} at {at}", file.path.display(), short(buf)));
        if let Some(m) = &file.view {
            return self.0.write_view(m, buf);
        }
        file.aligned(buf.as_ptr().addr(), buf.len(), Some(at))?;
        self.0.before_write(file, Some(at), buf.len())?;
        let n = file.f.write_at(buf, at)?;
        self.0.wrote(file.as_fd(), at..at + n as u64, file.direct)?;
        Ok(n)
    }
    #[track_caller]
    fn set_len(&self, fd: &impl AsDescriptor<Self>, len: u64) -> io::Result<()> {
        let _world = WorldCall::enter();
        let fd = fd.as_descriptor().fd()?;
        self.0.enter_fd("set_len", fd.as_fd(), |l| format!("{l} {len}"))?;
        self.0.huge_set_len(fd.as_fd(), len)?;
        self.0.refuse_device_resize(fd.as_fd())?;
        sys::ftruncate(fd.as_fd(), len)?;
        self.0.truncated(fd.as_fd(), len)
    }
    /// `futimens`: a call that opens a journal handle, so it reports an aborted filesystem. "Now"
    /// is the world's calendar time for one of the world's files, as every stamp of theirs is.
    #[track_caller]
    fn set_times(&self, fd: &impl AsDescriptor<Self>, times: FileTimes) -> io::Result<()> {
        let _world = WorldCall::enter();
        let fd = fd.as_descriptor().fd()?;
        self.0.enter_fd("set_times", fd.as_fd(), str::to_owned)?;
        sys::set_times(fd.as_fd(), self.0.on_world_clock(fd.as_fd(), times))
    }
    #[track_caller]
    fn fallocate(&self, fd: &impl AsDescriptor<Self>, mode: FallocateFlags, at: u64, len: u64) -> io::Result<()> {
        let _world = WorldCall::enter();
        let fd = fd.as_descriptor().fd()?;
        self.0.enter_fd("fallocate", fd.as_fd(), |l| format!("{l} {mode:?} {at} {len}"))?;
        self.0.huge_fallocate(fd.as_fd(), mode, at, len)?;
        self.0.before_rewrite(fd.as_fd(), at..at.saturating_add(len))?;
        sys::fallocate(fd.as_fd(), mode, at, len)?;
        // A punched, zeroed or shifted range is rewritten; a plain allocation writes no byte.
        let rewrites = libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_ZERO_RANGE | libc::FALLOC_FL_COLLAPSE_RANGE | libc::FALLOC_FL_INSERT_RANGE;
        if mode.bits() & rewrites == 0 {
            return Ok(());
        }
        let end = if mode.bits() & (libc::FALLOC_FL_COLLAPSE_RANGE | libc::FALLOC_FL_INSERT_RANGE) == 0 {
            at.saturating_add(len)
        } else {
            u64::MAX
        };
        self.0.wrote(fd.as_fd(), at..end, false)
    }
    #[track_caller]
    fn xattr_get(&self, fd: &impl AsDescriptor<Self>, name: &CStr, buf: &mut [u8]) -> io::Result<usize> {
        let _world = WorldCall::enter();
        let fd = fd.as_descriptor().fd()?;
        self.0.enter_fd("xattr_get", fd.as_fd(), |l| format!("{l} {}", name.to_string_lossy()))?;
        sys::xattr_get(fd.as_fd(), name, buf)
    }
    #[track_caller]
    fn xattr_set(&self, fd: &impl AsDescriptor<Self>, name: &CStr, value: &[u8], flags: XattrFlags) -> io::Result<()> {
        let _world = WorldCall::enter();
        let fd = fd.as_descriptor().fd()?;
        self.0.enter_fd("xattr_set", fd.as_fd(), |l| format!("{l} {} {}", name.to_string_lossy(), short(value)))?;
        sys::xattr_set(fd.as_fd(), name, value, flags)
    }
    #[track_caller]
    fn flock(&self, fd: &impl AsDescriptor<Self>, op: FlockOp) -> io::Result<()> {
        let _world = WorldCall::enter();
        let fd = fd.as_descriptor().fd()?;
        self.0.enter_fd_flags("flock", fd.as_fd(), Some(op.bits()), |l| format!("{l} {op:?}"))?;
        sys::flock(fd.as_fd(), op)
    }
    #[track_caller]
    fn ofd_lock(&self, fd: &impl AsDescriptor<Self>, lock: &OfdLock) -> io::Result<()> {
        let _world = WorldCall::enter();
        let fd = fd.as_descriptor().fd()?;
        self.0.enter_fd("ofd_lock", fd.as_fd(), |l| format!("{l} {:?} {} {}", lock.kind, lock.start, lock.len))?;
        sys::ofd(fd.as_fd(), OfdCommand::Set, lock).map(drop)
    }
    #[track_caller]
    fn ofd_query(&self, fd: &impl AsDescriptor<Self>, lock: &OfdLock) -> io::Result<OfdLock> {
        let _world = WorldCall::enter();
        let fd = fd.as_descriptor().fd()?;
        self.0.enter_fd("ofd_query", fd.as_fd(), |l| format!("{l} {:?} {} {}", lock.kind, lock.start, lock.len))?;
        sys::ofd(fd.as_fd(), OfdCommand::Get, lock)
    }
    #[track_caller]
    fn open_by_handle_at(&self, mount: &impl AsDescriptor<Self>, handle: &FileHandle, opts: &WorldOpenOptions) -> io::Result<SimFile> {
        let _world = WorldCall::enter();
        let truncate = opts.is_truncate();
        let opts = &OpenOptions::from(opts);
        let f = self.open_handle(mount.as_descriptor().fd()?, handle, opts)?;
        self.0.opened_file(f, truncate)
    }
}
