//! A device under the files: a cache flush that fails takes the unflushed writes of every file
//! on the device with it, and may abort the filesystem, after which each filesystem answers as
//! it was measured to.
//!
//! - **A failed flush** (`flush: EIO` at a durability point, or [`SimFs::fail_flush`]) marks
//!   every unsynced page of every file on the devices that share the failing device's cache as
//!   lost (`writeback.rs`), and a device node's unflushed writes as dropped (`device.rs`): a
//!   later sync answers `Ok` and does not bring them back.
//! - **An abort** (`abort: true`, or [`SimFs::fail_commit`]) is recorded in
//!   `<world>/crash/aborted/<volume>`, so every process of the world answers alike until the
//!   machine's next boot. ext4 and btrfs answer `EROFS` to every call that changes the
//!   filesystem, xfs `EIO` to every call. A sync that has nothing of its own to write answers
//!   `Ok` on ext4 and makes nothing durable, as a directory's sync does there, and on xfs and
//!   btrfs when the fault says `dir_sync: lies`.
//!
//! A model checker tried a failed flush against other files' writers and syncers: what the failure
//! dropped is never made durable by a later sync, and what was written and synced after it
//! survives.

use std::{borrow::ToOwned, format, fs, io, os::fd::BorrowedFd, path::Path, string::String, vec::Vec};

use cleantest_machine::MountKind;
use cleantest_process::kernel::fd_path;
use worldports::OpenOptions as WorldOpenOptions;

use super::{
    Shared, SimFs,
    crash::{Crash, each_file},
    volume::Volume,
};
use crate::{points::Flush, shm::errno_name};

/// What a durability point did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Synced {
    /// It reached the device: the caller records the image.
    Durable,
    /// It answered `Ok` and made nothing durable: a lie, or a sync on an aborted filesystem.
    Nothing,
}

/// The calls that change a filesystem, by the name each enters the world with.
const CHANGES: &[&str] = &[
    "write",
    "write_at",
    "set_len",
    "fallocate",
    "create_dir_all",
    "remove_file",
    "rename",
    "hard_link",
    "remove_dir",
    "link_at",
    "unlink_at",
    "xattr_set",
    "set_times",
    "file.write",
    "file.write_all",
];
/// The durability points, which answer an abort by what they have to write (`sync_aborted`).
const SYNCS: &[&str] = &["sync_all", "sync_data"];

/// The errno an aborted filesystem of `kind` answers with: xfs shuts down (`EIO`), ext4 and
/// btrfs go read-only (`EROFS`).
const fn aborted_errno(kind: MountKind) -> i32 {
    match kind {
        MountKind::Xfs => libc::EIO,
        _ => libc::EROFS,
    }
}

impl Crash {
    /// Records that the filesystem `volume` aborted; `lies` when a directory's sync answers
    /// `Ok` afterwards where the filesystem would report the abort.
    pub(super) fn abort(&self, volume: &str, lies: bool) -> io::Result<()> {
        self.locks()?;
        let dir = self.dir.join("aborted");
        fs::create_dir_all(&dir)?;
        fs::write(dir.join(volume), if lies { "lies" } else { "" })
    }
    /// Whether the filesystem `volume` has aborted this boot, and if so whether a directory's
    /// sync lies.
    pub(super) fn aborted(&self, volume: &str) -> Option<bool> {
        fs::read_to_string(self.dir.join("aborted").join(volume)).ok().map(|t| t == "lies")
    }
    /// Whether any filesystem of the world has aborted this boot.
    pub(super) fn any_aborted(&self) -> bool {
        self.dir.join("aborted").exists()
    }
    /// The machine's next boot mounts every filesystem again.
    pub(super) fn clear_aborts(&self) -> io::Result<()> {
        match fs::remove_dir_all(self.dir.join("aborted")) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

impl Shared {
    /// The volume holding the SUT's path `p`, if its filesystem has aborted, with whether a
    /// directory's sync lies there.
    fn aborted_at(&self, p: &Path) -> Option<(Volume, bool)> {
        // No file of the world exists before its directory does, and none has failed.
        self.files().root.get()?;
        let crash = self.crash().ok()?;
        if !crash.any_aborted() {
            return None;
        }
        let v = self.volume_at(&super::model_path(&super::parts(p)))?;
        let lies = crash.aborted(&v.id)?;
        Some((v, lies))
    }
    /// Whether the real file `real` is on a filesystem that has aborted.
    pub(super) fn is_aborted(&self, real: &Path) -> bool {
        self.sut_path(real).is_some_and(|p| self.aborted_at(Path::new(&p)).is_some())
    }
    /// Answers the call `fs.<call>` on `p` as an aborted filesystem does: `EROFS` to a call that
    /// changes it (ext4, btrfs), `EIO` to every call (xfs); journaled. A durability point is
    /// answered by [`sync_point`](Self::sync_point) instead, by what it has to write.
    pub(super) fn refuse_aborted(&self, call: &str, p: &Path) -> io::Result<()> {
        if SYNCS.contains(&call) {
            return Ok(());
        }
        let Some((v, _)) = self.aborted_at(p) else { return Ok(()) };
        let kind = v.filesystem();
        if kind != MountKind::Xfs && !CHANGES.contains(&call) {
            return Ok(());
        }
        Err(self.aborted_answer(call, p, kind))
    }
    /// Answers an open of `p` for writing as an aborted filesystem does.
    pub(super) fn refuse_aborted_open(&self, call: &str, p: &Path, opts: &WorldOpenOptions) -> io::Result<()> {
        let changes = opts.is_write() || opts.is_append() || opts.is_truncate() || opts.is_create() || opts.is_create_new();
        match self.aborted_at(p) {
            Some((v, _)) if changes && v.filesystem() != MountKind::Xfs => Err(self.aborted_answer(call, p, v.filesystem())),
            _ => Ok(()),
        }
    }
    fn aborted_answer(&self, call: &str, p: &Path, kind: MountKind) -> io::Error {
        let e = io::Error::from_raw_os_error(aborted_errno(kind));
        self.process.journal.record_text("fs", call, format!("{} {} (the filesystem aborted)", p.display(), errno_name(&e)));
        e
    }
    /// A durability point `call` on descriptor `fd` whose filesystem has aborted, answered as
    /// that filesystem was measured to: `None` when it has not aborted.
    ///
    /// - ext4: a file with nothing of its own to write, and a directory, answer `Ok` and make
    ///   nothing durable; a file with unwritten pages answers `EROFS`.
    /// - btrfs: `EROFS`; xfs: `EIO`. A directory's sync answers `Ok` on either when the fault
    ///   said `dir_sync: lies`.
    pub(super) fn sync_aborted(&self, call: &str, fd: BorrowedFd<'_>, label: &str) -> Option<io::Result<Synced>> {
        let (v, lies) = self.aborted_at(Path::new(label))?;
        let kind = v.filesystem();
        let dir = fs::metadata(fd_path(fd)).is_ok_and(|m| m.is_dir());
        let unwritten = !dir && self.crash().is_ok_and(|c| c.has_unwritten(&fd_path(fd)));
        let ok = match kind {
            MountKind::Xfs | MountKind::Btrfs => dir && lies,
            _ => !unwritten,
        };
        if !ok {
            return Some(Err(self.aborted_answer(call, Path::new(label), kind)));
        }
        self.process.journal.record_text("fs", call, format!("{label} ok, nothing made durable (the filesystem aborted)"));
        Some(Ok(Synced::Nothing))
    }
    /// An `msync(MS_SYNC)` reached the file at `real`: on a filesystem that has aborted it
    /// answers the abort, having written nothing.
    pub(super) fn msync_point(&self, real: &Path) -> io::Result<()> {
        let Some(p) = self.sut_path(real) else { return Ok(()) };
        match self.aborted_at(Path::new(&p)) {
            Some((v, _)) => Err(self.aborted_answer("msync", Path::new(&p), v.filesystem())),
            None => Ok(()),
        }
    }
    /// A cache flush failed under a durability point on a file of `volume`: the unflushed
    /// writes of every file on the failing device are dropped, and the filesystem aborts when
    /// the fault says so.
    pub(super) fn flush_failed(&self, volume: &Volume, flush: &Flush) -> io::Result<()> {
        let device = flush.device.as_deref().or(volume.device.as_deref());
        self.drop_unflushed(device, &volume.id)?;
        if flush.abort {
            self.crash()?.abort(&volume.id, flush.dir_sync_lies)?;
        }
        Ok(())
    }
    /// Drops the unflushed writes of every file on a device that shares `device`'s cache; with
    /// no device (the root filesystem, which declares none), of every file of the volume `on`.
    fn drop_unflushed(&self, device: Option<&str>, on: &str) -> io::Result<()> {
        let Some(root) = self.files().root.get().cloned() else { return Ok(()) };
        let crash = self.crash()?;
        let hit: Vec<String> = {
            let host = self.process.machine.host.lock();
            let blocks = host.machine.blocks();
            self.volumes_unlocked(&host.machine)
                .into_iter()
                .filter(|v| match (device, v.device.as_deref()) {
                    (Some(d), Some(x)) => blocks.shares_flush_domain(d, x),
                    _ => v.id == on,
                })
                .map(|v| v.id)
                .collect()
        };
        each_file(&root, &mut |p, _| match self.volume_of(p) {
            Some(v) if hit.contains(&v.id) => crash.cache_dropped(p),
            _ => Ok(()),
        })
    }
}

impl SimFs {
    /// The cache flush of the block device `device` fails with no call of the process failing:
    /// the unflushed writes of every file on it are dropped.
    pub(crate) fn fail_flush(&self, device: &str) -> io::Result<()> {
        if self.0.process.machine.host.lock().machine.blocks().facts(device).is_none() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("`{device}` is no block device of `world.host.block`")));
        }
        self.0.root()?;
        self.0.drop_unflushed(Some(device), "")
    }
    /// The filesystem holding `path` fails its own commit, with no call of the process failing
    /// (ext4's periodic journal commit): its device's unflushed writes are dropped and it
    /// aborts; `lies` as `dir_sync: lies` says.
    pub(crate) fn fail_commit(&self, path: &str, lies: bool) -> io::Result<()> {
        self.0.root()?;
        let Some(volume) = self.0.volume_at(&super::model_path(&super::parts(Path::new(path)))) else {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, format!("`{path}` is on a RAM-backed mount, which has no commit to fail")));
        };
        self.0.flush_failed(
            &volume,
            &Flush {
                device: None,
                abort: true,
                dir_sync_lies: lies,
            },
        )?;
        self.0.process.journal.record_text("fs", "abort", path.to_owned());
        Ok(())
    }
}
