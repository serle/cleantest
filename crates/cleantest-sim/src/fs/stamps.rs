//! The times of the world's files are read on the world's wall clock: a file the world makes or
//! writes is stamped with the calendar time its clock has then, so a stamp and a reading of
//! `Os::clock_gettime` agree whatever the host's calendar says, and a test that sets its clock
//! (`SimClock::at`) sees its files dated by it. `Fs::set_times` with "now" sets the same time.
//!
//! The stamp is the file's modification time (and its access time when the world makes it). The
//! change time and the birth time stay the host's: no call sets them. A write that does not go
//! through the files part (a store through a mapping, a write by a child process) leaves the
//! host's stamp too, and so does a directory whose entries change.

use std::os::fd::{AsRawFd, BorrowedFd};

use worldports::{FileTime, FileTimes};

use super::Shared;

/// Nanoseconds in a second.
const SECOND: i64 = 1_000_000_000;

impl Shared {
    /// Stamps descriptor `fd`'s file as written now on the world's wall clock; `made` stamps
    /// its access time as well, as for a file that did not exist. The caller has checked that
    /// the file is one of the world's.
    ///
    /// A stamp that cannot be set is left as the host's: the write it follows has succeeded,
    /// and a descriptor opened for reading only (a truncating open) may refuse it.
    pub(super) fn stamp(&self, fd: BorrowedFd<'_>, made: bool) {
        if cfg!(miri) {
            // Miri has no `futimens`; under it the files' times are not read either.
            return;
        }
        let wall = self.process.machine.clock.wall_now_unobserved().as_unix_nanos();
        let now = libc::timespec {
            tv_sec: wall.div_euclid(SECOND),
            tv_nsec: wall.rem_euclid(SECOND),
        };
        let kept = libc::timespec { tv_sec: 0, tv_nsec: libc::UTIME_OMIT };
        let times = [if made { now } else { kept }, now];
        // SAFETY: `futimens` on a live descriptor the caller borrows, with a pointer to two
        // `timespec`s that outlive the call; it changes the file's times only.
        let _ = unsafe { libc::futimens(fd.as_raw_fd(), times.as_ptr()) };
    }
    /// `times` as `Fs::set_times` sets them on descriptor `fd`: for one of the world's files
    /// "now" is the world's calendar time, not the host's, so a time set by name and a time
    /// stamped by a write agree.
    pub(super) fn on_world_clock(&self, fd: BorrowedFd<'_>, times: FileTimes) -> FileTimes {
        if !self.is_world_file(fd) {
            return times;
        }
        let now = FileTime::At(self.process.machine.clock.wall_now_unobserved());
        let on_clock = |t| if t == FileTime::Now { now } else { t };
        FileTimes {
            accessed: on_clock(times.accessed),
            modified: on_clock(times.modified),
        }
    }
}
