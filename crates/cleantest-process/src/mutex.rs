//! The one mutex of shared memory: a process-shared robust `pthread` mutex of the NORMAL kind,
//! placed inside a mapping every participant maps, so a holder killed with it costs the next
//! taker a clean-up of what the dead one left, never a hang.
//!
//! ```text
//!   lock() ──► 0 ─────────────► Taken::Clean       the last holder unlocked it
//!          └─► EOWNERDEAD ────► Taken::OwnerDied   the last holder died with it: the caller
//!                │                                  cleans up; the guard made it consistent
//!                └ pthread_mutex_consistent
//! ```
//!
//! Its users: the host block's writer lock (a writer's unfinished copy is never published), and
//! each slot of the crash model's lock table (the next recorder cleans what the dead one left
//! aside).
//!
//! Both uses were model-checked with a holder that dies at any step: the next taker always gets
//! the lock, and finds nothing half written that a reader or a crash could see.

use core::{cell::UnsafeCell, mem::MaybeUninit};
use std::io;

/// The mutex, as it sits in a mapping: one `pthread_mutex_t`, so a table of them is an array.
#[repr(transparent)]
pub struct RobustMutex {
    m: UnsafeCell<libc::pthread_mutex_t>,
}

// SAFETY: the mutex is process-shared, made for use from any thread of any process; it is touched
// only through `pthread_mutex_*`, which synchronise themselves.
unsafe impl Sync for RobustMutex {}

/// How the lock was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Taken {
    /// From a holder that unlocked it.
    Clean,
    /// From a holder that died with it (`EOWNERDEAD`): what it was doing was never finished.
    OwnerDied,
}

impl RobustMutex {
    /// Returns a mutex to be placed in a mapping, initialised by [`RobustMutex::init`] once there.
    pub const fn unset() -> Self {
        // SAFETY: `pthread_mutex_t` is a C struct of integers, valid all zero; `init` sets it up
        // before any use.
        let m = unsafe { MaybeUninit::zeroed().assume_init() };
        Self { m: UnsafeCell::new(m) }
    }
    /// Initialises the mutex where it now lives: robust, process-shared, NORMAL.
    ///
    /// # Safety
    ///
    /// The mutex is at its final address, inside a shared mapping, and no thread of any process
    /// uses it yet.
    ///
    /// # Errors
    ///
    /// When `pthread_mutexattr_*` or `pthread_mutex_init` refuse.
    pub unsafe fn init(&self) -> io::Result<()> {
        let mut attr = MaybeUninit::<libc::pthread_mutexattr_t>::uninit();
        // SAFETY: `attr` is valid for writes; init fills it before any other use.
        check(unsafe { libc::pthread_mutexattr_init(attr.as_mut_ptr()) })?;
        // SAFETY: `attr` was initialised above.
        check(unsafe { libc::pthread_mutexattr_setpshared(attr.as_mut_ptr(), libc::PTHREAD_PROCESS_SHARED) })?;
        // SAFETY: as above.
        check(unsafe { libc::pthread_mutexattr_setrobust(attr.as_mut_ptr(), libc::PTHREAD_MUTEX_ROBUST) })?;
        // SAFETY: as above.
        check(unsafe { libc::pthread_mutexattr_settype(attr.as_mut_ptr(), libc::PTHREAD_MUTEX_NORMAL) })?;
        // SAFETY: the lock is at its final address and unused (this fn's `# Safety`); `attr` is
        // initialised.
        let r = check(unsafe { libc::pthread_mutex_init(self.m.get(), attr.as_ptr()) });
        // SAFETY: `attr` was initialised and is not used again.
        unsafe { libc::pthread_mutexattr_destroy(attr.as_mut_ptr()) };
        r
    }
    /// Takes the lock, made consistent when its holder died.
    ///
    /// # Errors
    ///
    /// When the lock is unusable (`ENOTRECOVERABLE`: a holder that took it after a death never
    /// made it consistent), or `pthread_mutex_lock` refuses.
    pub fn lock(&self) -> io::Result<(Guard<'_>, Taken)> {
        // SAFETY: the mapping's creator initialised the mutex before any other participant
        // existed (`init`'s `# Safety`), and the mapping outlives `self`.
        let r = unsafe { libc::pthread_mutex_lock(self.m.get()) };
        let taken = if r == libc::EOWNERDEAD {
            // SAFETY: this thread holds the mutex after `EOWNERDEAD`, as `consistent` requires.
            check(unsafe { libc::pthread_mutex_consistent(self.m.get()) })?;
            Taken::OwnerDied
        } else {
            check(r)?;
            Taken::Clean
        };
        Ok((Guard { lock: self }, taken))
    }
}

/// The mutex, held until dropped.
pub struct Guard<'a> {
    lock: &'a RobustMutex,
}

impl Drop for Guard<'_> {
    fn drop(&mut self) {
        // SAFETY: this thread took the mutex in `lock` and holds it until now.
        unsafe { libc::pthread_mutex_unlock(self.lock.m.get()) };
    }
}

fn check(r: i32) -> io::Result<()> {
    if r == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(r)) }
}
