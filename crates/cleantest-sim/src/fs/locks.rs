//! The crash model's lock table: a fixed table of process-shared robust mutexes of the NORMAL
//! kind in `<world>/crash/locks`, every one initialised when the world is built, before any
//! participant exists. A file's lock is `locks[hash(st_dev, st_ino) % N]`; nothing is ever
//! inserted, so no recorder initialises a lock another may hold.
//!
//! Without the lock, a recorder's older whole-file copy can be published after another's later
//! range image, and a crash then loses bytes whose sync returned. A model checker found no such
//! run with it.

use core::{mem::size_of, ptr::NonNull};
use std::{fs::OpenOptions, io, os::fd::AsFd, path::Path};

use cleantest_process::{
    kernel as raw,
    mutex::{Guard, RobustMutex, Taken},
};

/// The table's size: two files sharing a lock only take turns more often.
pub(crate) const LOCKS: usize = 64;

/// The table's bytes: `LOCKS` mutexes, one after another.
const TABLE_BYTES: usize = LOCKS * size_of::<RobustMutex>();

/// The mapped table.
///
/// Its locks are robust process-shared `pthread` mutexes in a shared mapping: Miri cannot run
/// them (`pthread` FFI over a raw mapping), so the contract tests' crash test
/// (`tests/contract/contract-tests/tests/world/crash.rs`) covers them, killing recorders that hold one.
pub(crate) struct LockTable {
    base: NonNull<RobustMutex>,
}
// SAFETY: the table is process-shared mutexes, made for use from any thread of any process;
// `base` is a mapping that lives as long as the table.
unsafe impl Send for LockTable {}
// SAFETY: as above: every access goes through `RobustMutex`, which synchronises itself.
unsafe impl Sync for LockTable {}

impl LockTable {
    /// Creates the table at `path`, every lock initialised robust, process-shared, NORMAL.
    ///
    /// On an error the mapping is unmapped (the file stays, in the world's directory).
    pub(crate) fn create(path: &Path) -> io::Result<Self> {
        let f = OpenOptions::new().read(true).write(true).create_new(true).open(path)?;
        f.set_len(TABLE_BYTES as u64)?;
        // SAFETY: no `MAP_FIXED`: the kernel picks the address.
        let p = unsafe { raw::mmap(0, TABLE_BYTES, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, Some(f.as_fd()), 0) }?;
        // Owned from here, so an error below unmaps it (the table's `Drop` only unmaps).
        let table = Self { base: p.cast() };
        for i in 0..LOCKS {
            // SAFETY: slot `i` is inside the new mapping, at its final address, and the file was
            // made by this call (`create_new`), so no other process has mapped it yet.
            unsafe { table.slot(i).init() }?;
        }
        Ok(table)
    }

    /// Maps the table at `path`, made and initialised by the world's test process before this
    /// process existed.
    pub(crate) fn join(path: &Path) -> io::Result<Self> {
        let f = OpenOptions::new().read(true).write(true).open(path)?;
        if f.metadata()?.len() < TABLE_BYTES as u64 {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        // SAFETY: no `MAP_FIXED`: the kernel picks the address.
        let p = unsafe { raw::mmap(0, TABLE_BYTES, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, Some(f.as_fd()), 0) }?;
        Ok(Self { base: p.cast() })
    }

    /// Returns the table's lock `i`, taken modulo the table's size.
    fn slot(&self, i: usize) -> &RobustMutex {
        // SAFETY: `i % LOCKS` is inside the mapping of `LOCKS` mutexes.
        let m = unsafe { self.base.add(i % LOCKS) };
        // SAFETY: the mapping lives as long as the table; a mutex is touched only through
        // `pthread_mutex_*`, so a shared reference to one other processes use is sound.
        unsafe { m.as_ref() }
    }

    /// Takes the lock of the file `(dev, ino)`. When its holder died with it, the lock is made
    /// consistent and the caller's `on_dead` cleans what the dead recorder left aside, under
    /// the lock, before anything else is done with the file.
    pub(crate) fn lock(&self, dev: u64, ino: u64, on_dead: impl FnOnce()) -> io::Result<Guard<'_>> {
        let (guard, taken) = self.slot(slot(dev, ino)).lock()?;
        if taken == Taken::OwnerDied {
            on_dead();
        }
        Ok(guard)
    }
}

impl Drop for LockTable {
    fn drop(&mut self) {
        // SAFETY: the table's own mapping, made in `create` or `join`, unmapped once here. Its
        // `Err` can only name a bad range, which both rule out, and `drop` has no caller to
        // report to.
        let _ = unsafe { raw::munmap(self.base.as_ptr().cast(), TABLE_BYTES) };
    }
}

/// The table slot of the file `(dev, ino)`.
fn slot(dev: u64, ino: u64) -> usize {
    let h = (dev.rotate_left(32) ^ ino).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    usize::try_from(h >> 58).unwrap_or(0) % LOCKS
}
