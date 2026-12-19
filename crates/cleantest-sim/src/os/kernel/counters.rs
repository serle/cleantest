//! `SimKernel`'s event counters: real eventfds, held in the machine's record until they close.

use core::num::NonZeroU64;
use std::{
    io::{self, IoSliceMut},
    os::fd::BorrowedFd,
};

use worldports::RwFlags;
use worldports_host::{Kernel as _, Linux};

use super::SimKernel;
use cleantest_process::kernel as raw;

/// Expands to `SimKernel`'s `Kernel` rows for event counters.
macro_rules! counter_rows {
    () => {
        #[track_caller]
        fn eventfd2(&self, initial: u32, flags: EventfdFlags) -> io::Result<OwnedFd> {
            Linux.eventfd2(initial, flags).map(|fd| self.hold(fd, "descriptor"))
        }
        #[track_caller]
        fn preadv2(&self, fd: BorrowedFd<'_>, bufs: &mut [IoSliceMut<'_>], at: Option<u64>, flags: RwFlags) -> io::Result<usize> {
            Linux.preadv2(fd, bufs, at, flags)
        }
        #[track_caller]
        fn write(&self, fd: BorrowedFd<'_>, buf: &[u8]) -> io::Result<usize> {
            Linux.write(fd, buf)
        }
    };
}

pub(super) use counter_rows;

impl SimKernel {
    /// Takes the count of eventfd `fd`; `None` while it is zero.
    pub(in crate::os) fn count_taken(&self, fd: BorrowedFd<'_>) -> io::Result<Option<NonZeroU64>> {
        let mut count = [0; 8];
        match Linux.preadv2(fd, &mut [IoSliceMut::new(&mut count)], None, RwFlags::NOWAIT) {
            Ok(8) => Ok(NonZeroU64::new(u64::from_ne_bytes(count))),
            Ok(_) => Err(io::Error::from_raw_os_error(libc::EINVAL)),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }
    /// Adds `n` to the count of `fd`; `None` while that would carry it past its maximum.
    pub(in crate::os) fn count_added(&self, fd: BorrowedFd<'_>, n: u64) -> io::Result<Option<()>> {
        if n == u64::MAX || !raw::is_eventfd(fd)? {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        match raw::write(fd, &n.to_ne_bytes()) {
            Ok(_) => Ok(Some(())),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
            Err(e) => Err(e),
        }
    }
}
