//! The model mounts' files: what `statfs` says of each, and a hugetlbfs mount's files as the
//! host model's huge-page objects (created named, sized in whole pages, fallocated from the
//! pool). A crash wipes the RAM-backed mounts and restores the rest, a filesystem on a block
//! device among them.

use core::ops::Range;
use std::{
    borrow::ToOwned,
    format,
    fs::{self, File, OpenOptions},
    io,
    os::fd::{AsFd, BorrowedFd},
    path::{Path, PathBuf},
    string::String,
    sync::Arc,
    vec,
};

use cleantest_machine::{HUGETLBFS_MAGIC, ObjectKey};
use worldports::{FallocateFlags, StatFs};

use super::{MODEL_STATFS, Shared, SimFile, SimFs, volume::VolumeKind};
use crate::{
    machine::Hold,
    os::{MappingBacking, memory::key_of},
};

impl SimFs {
    /// How a message and a test name what a mapping is backed by: a file of the world by its path,
    /// a memory file by its name.
    pub(crate) fn object_name(&self, backing: &MappingBacking) -> String {
        let MappingBacking::File { name, .. } = backing else { return "anonymous memory".into() };
        let name = name.strip_suffix(" (deleted)").unwrap_or(name);
        let memory = name.strip_prefix("/memfd:").map(ToOwned::to_owned);
        memory.or_else(|| self.0.model_of(Path::new(name))).unwrap_or_else(|| name.to_owned())
    }
}

impl Shared {
    /// The model's path of a real file of the world (`/dev/hugepages/a`).
    fn model_of(&self, real: &Path) -> Option<String> {
        let rest = real.strip_prefix(self.files().root.get()?).ok()?;
        Some(format!("/{}", rest.display()))
    }
    /// The huge page size of the hugetlbfs mount holding `real`, if it is on one.
    fn huge_page_of(&self, real: &Path) -> Option<usize> {
        let model = self.model_of(real)?;
        let f = self.process.machine.host.lock().mount_of(&model)?;
        (f.f_type == HUGETLBFS_MAGIC).then(|| usize::try_from(f.bsize).unwrap_or(2 << 20))
    }
    /// `statfs` of a file of the world: its model mount's facts, else the model tmpfs.
    pub(super) fn statfs_of(&self, real: &Path) -> StatFs {
        let Some(f) = self.model_of(real).and_then(|m| self.process.machine.host.lock().mount_of(&m)) else {
            return MODEL_STATFS;
        };
        StatFs {
            fs_type: f.f_type,
            block_size: f.bsize,
            blocks: f.blocks,
            blocks_free: f.bfree,
        }
    }
    /// Opens `real` for the SUT's `path`: the crash model's intent first when it may create a
    /// name, a hugetlbfs file registered as a huge-page object, a view marked as the model's.
    #[track_caller]
    pub(super) fn open_real(self: &Arc<Self>, path: PathBuf, real: &Path, opts: &OpenOptions) -> io::Result<SimFile> {
        let view = self.view_of(&path);
        let fresh = view.is_none() && real.symlink_metadata().is_err();
        if fresh {
            self.intend_create(real, false)?;
        }
        let f = opts.open(real)?;
        if fresh && self.is_world_file(f.as_fd()) {
            self.stamp(f.as_fd(), true);
        }
        if fresh && let Some(page) = self.huge_page_of(real) {
            let key = key_of(f.as_fd())?;
            let mut h = self.process.machine.host.lock();
            if h.is_accounted() {
                h.huge_object(key, page, true)?;
            }
            h.huge_files.insert(key, page);
        }
        let direct = super::resource::is_direct(f.as_fd());
        let volume = self.volume_of(real);
        let dio_align = if direct { volume.as_ref().map_or(0, |v| v.dio_align) } else { 0 };
        let device = volume.is_some_and(|v| v.kind == VolumeKind::Device);
        Ok(SimFile {
            _hold: Hold::new(&self.process, f.as_fd(), format!("file {}", path.display())),
            f,
            path,
            view,
            fs: Arc::clone(self),
            direct,
            dio_align,
            device,
        })
    }
    fn huge_key(&self, fd: BorrowedFd<'_>) -> Option<(ObjectKey, usize)> {
        let key = key_of(fd).ok()?;
        self.process.machine.host.lock().huge_files.get(&key).map(|p| (key, *p))
    }
    /// `ftruncate` of a hugetlbfs file: whole pages only (`EINVAL`), as hugetlbfs answers.
    pub(super) fn huge_set_len(&self, fd: BorrowedFd<'_>, len: u64) -> io::Result<()> {
        match self.huge_key(fd) {
            Some((_, page)) if !len.is_multiple_of(page as u64) => Err(io::Error::from_raw_os_error(libc::EINVAL)),
            _ => Ok(()),
        }
    }
    /// `fallocate` of a hugetlbfs file: pages taken from (or, punched, returned to) the pool;
    /// `ENOSPC` past what it has.
    pub(super) fn huge_fallocate(&self, fd: BorrowedFd<'_>, mode: FallocateFlags, at: u64, len: u64) -> io::Result<()> {
        let Some((key, page)) = self.huge_key(fd) else { return Ok(()) };
        let page = page as u64;
        let first = at / page;
        // `at` and `len` are the SUT's: a range past `u64::MAX` is the kernel's `EFBIG`.
        let end = at.checked_add(len).ok_or_else(|| io::Error::from_raw_os_error(libc::EFBIG))?;
        let pages = end.div_ceil(page) - first;
        let mut h = self.process.machine.host.lock();
        if !h.is_accounted() {
            return Ok(());
        }
        if mode.contains(FallocateFlags::PUNCH_HOLE) {
            h.huge_punch(key, first, pages).map(drop)
        } else {
            h.huge_fallocate(key, first, pages).map(drop)
        }
    }
    /// An unlink of `real`: a hugetlbfs file's name gone from its object.
    pub(super) fn unname(&self, real: &Path) {
        let Ok(f) = File::open(real) else { return };
        if let Some((key, _)) = self.huge_key(f.as_fd()) {
            let mut h = self.process.machine.host.lock();
            h.huge_unname(key);
            h.huge_files.remove(&key);
        }
    }
}

impl SimFs {
    /// An `msync(MS_SYNC)` over `range` of the file at `real`: that range's image recorded.
    pub(crate) fn durable_range(&self, real: &Path, range: Range<u64>) -> io::Result<()> {
        if self.0.sut_path(real).is_none() {
            return Ok(());
        }
        self.0.msync_point(real)?;
        self.0.crash()?.durable(real, Some(range))
    }
    /// An `msync(MS_SYNC)` over `range` of the file at `real` that answered the writeback error
    /// `errno`: the range's dirty pages are lost (or, `ENOSPC`/`EDQUOT`, reverted).
    pub(crate) fn writeback_failed_range(&self, real: &Path, range: Range<u64>, errno: i32) -> io::Result<()> {
        if self.0.sut_path(real).is_none() {
            return Ok(());
        }
        self.0.crash()?.writeback_failed(real, errno, Some(range), None)
    }
    /// The machine's crash, for the files: the RAM-backed mounts (`/dev/shm`, every declared
    /// tmpfs and hugetlbfs, a real hugetlbfs) wiped, every pending namespace operation reverted,
    /// every other file (a real ext4's too) restored to its durable image, the views dropped.
    pub(crate) fn crash(&self) -> io::Result<()> {
        self.stop(false)
    }
    /// The machine's clean reboot, for the files: every file made durable as it stands and
    /// every pending namespace operation with it, then what a crash does, which finds nothing to
    /// lose but the RAM-backed mounts.
    pub(crate) fn reboot(&self) -> io::Result<()> {
        self.stop(true)
    }
    fn stop(&self, clean: bool) -> io::Result<()> {
        let Some(root) = self.0.files().root.get().cloned() else { return Ok(()) };
        let (mut roots, real_wiped) = self.0.real_crash();
        let mut wiped = vec![root.join("dev/shm")];
        wiped.extend(real_wiped);
        // A filesystem on a block device keeps its files: they are restored below, as the root's.
        for m in self.0.process.machine.host.lock().machine.mounts().specs().filter(|m| !m.kind.is_on_disk()) {
            wiped.push(root.join(m.path.trim_start_matches('/')));
        }
        roots.insert(0, root);
        if clean {
            // A RAM-backed mount's files are about to go: nothing of them is made durable.
            // Nor is anything on a filesystem that aborted: it writes nothing more.
            self.0.crash()?.settle(&roots, &|p| wiped.iter().any(|w| p.starts_with(w)) || self.0.is_aborted(p))?;
        }
        for d in &wiped {
            if let Ok(entries) = fs::read_dir(d) {
                for e in entries.flatten() {
                    let p = e.path();
                    if p.is_dir() { fs::remove_dir_all(&p)? } else { fs::remove_file(&p)? }
                }
            }
        }
        let (spec, generation) = {
            let h = self.0.process.machine.host.lock();
            (h.machine.spec().crash, h.machine.boot_generation())
        };
        let seed = self.0.process.machine.seed();
        // Each file draws its own prefix: the seed is mixed with the file's path in the world.
        let torn = |p: &Path, nth: u64, at: u64, len: u64| {
            let unit = self.0.volume_of(p).map_or(0, |v| u64::from(v.atomic_unit));
            let name = self.0.sut_path(p).unwrap_or_default();
            let seed = name.bytes().fold(seed, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
            spec.torn_len(seed, generation, nth, at, len, unit)
        };
        self.0.crash()?.crash(&roots, &torn)?;
        if let Ok(run) = self.0.process.machine.run() {
            let _ = fs::remove_dir_all(run.join("view"));
        }
        self.0.process.machine.host.lock().huge_files.clear();
        Ok(())
    }
}
