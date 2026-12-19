//! `SimOs`'s event counters (eventfds), as items of its `Os` implementation: real ones, which
//! another thread, a child or a card adds to. The calls that wait read their deadline on the
//! world's clock, as every wait of `SimOs` does.

use std::{
    format, io,
    os::fd::{AsRawFd, BorrowedFd},
    string::String,
};

use worldports::Timestamp;

use super::SimOs;
use crate::shm::errno_name;

/// Expands to `SimOs`'s calls on event counters.
macro_rules! counter_calls {
    () => {
        #[track_caller]
        fn eventfd(&self, initial: u32, flags: EventfdFlags) -> io::Result<Self::Fd> {
            let _call = announce("os.eventfd", || format!("{initial} {flags:?}"));
            self.inner.eventfd(initial, flags)
        }
        #[track_caller]
        fn eventfd_read(&self, fd: &(impl AsDescriptor<Self> + ?Sized)) -> io::Result<Option<NonZeroU64>> {
            let _call = begin_call();
            run::answered(self.inner.eventfd_read(&inner_descriptor(fd)))
        }
        #[track_caller]
        fn eventfd_read_by(&self, fd: &(impl AsDescriptor<Self> + ?Sized), deadline: Timestamp) -> io::Result<Option<NonZeroU64>> {
            let _world = WorldCall::enter();
            let fd = fd.as_descriptor().fd()?;
            self.count_until("eventfd_read_by", fd, libc::POLLIN, deadline, || self.kernel().count_taken(fd))
        }
        #[track_caller]
        fn eventfd_write(&self, fd: &(impl AsDescriptor<Self> + ?Sized), n: u64) -> io::Result<Option<()>> {
            let _call = begin_call();
            run::answered(self.inner.eventfd_write(&inner_descriptor(fd), n))
        }
        #[track_caller]
        fn eventfd_write_by(&self, fd: &(impl AsDescriptor<Self> + ?Sized), n: u64, deadline: Timestamp) -> io::Result<Option<()>> {
            let _world = WorldCall::enter();
            let fd = fd.as_descriptor().fd()?;
            self.count_until("eventfd_write_by", fd, libc::POLLOUT, deadline, || self.kernel().count_added(fd, n))
        }
    };
}

pub(super) use counter_calls;

impl SimOs {
    /// Makes `look` until it answers or `deadline` passes on the world's clock, waiting for
    /// `events` on `fd` between looks.
    #[track_caller]
    pub(super) fn count_until<T>(&self, call: &'static str, fd: BorrowedFd<'_>, events: i16, deadline: Timestamp, look: impl Fn() -> io::Result<Option<T>>) -> io::Result<Option<T>> {
        self.enter(call, || format!("{}", fd.as_raw_fd()))?;
        let r = loop {
            let passed = self.process.machine.clock.now_unobserved() >= deadline;
            match look() {
                Ok(None) if !passed => {}
                other => break other,
            }
            let mut wait = [libc::pollfd {
                fd: fd.as_raw_fd(),
                events,
                revents: 0,
            }];
            if let Err(e) = self.ppoll(&mut wait, Some(deadline)) {
                break Err(e);
            }
        };
        let how = match &r {
            Ok(Some(_)) => String::from("ok"),
            Ok(None) => String::from("TimedOut"),
            Err(e) => errno_name(e),
        };
        self.process.journal.record_text("os", call, format!("{} {how}", fd.as_raw_fd()));
        r
    }
}
