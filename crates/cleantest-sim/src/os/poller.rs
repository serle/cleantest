//! A test world's readiness pollers: a real `epoll` over the real descriptors behind the world's
//! objects, so levels, edges and one-shots are the kernel's own, waited for on the world's clock.
//! What a simulated object shows beyond its descriptor (a socket's pending error, bytes its card
//! has no page for) is put right before the program sees it, as a poll's is.

use core::{cell::RefCell, time::Duration};
use std::{
    collections::BTreeMap,
    format, io,
    os::fd::{AsFd as _, AsRawFd as _, BorrowedFd, OwnedFd, RawFd},
    process,
    string::String,
    sync::{Mutex, MutexGuard, PoisonError},
    thread, vec,
    vec::Vec,
};

use worldports::{Event, Forked, Timestamp, Token};
use worldports_host::{EpollCtl, Kernel as _, LibcPoller, Linux};

use super::{
    SimKernel, SimOs,
    children::wait_refusal,
    errno_name,
    wait_table::{Waited, readiness},
};
use crate::sched::run;
use cleantest_process::kernel as raw;

/// How long one real wait lasts before the world's clock is read again.
const RECHECK: Duration = Duration::from_millis(1);
/// The events one wait reports at most, as the host's does.
const MOST: usize = 64;

/// The ways to watch in which one report uses a change up.
const ONCE_TOLD: u32 = (libc::EPOLLET | libc::EPOLLONESHOT).cast_unsigned();

/// One descriptor of a poller: what the program gave with it.
#[derive(Clone, Copy)]
struct Watched {
    events: u32,
    token: u64,
}

/// One poller: the process that made it, and what it watches by descriptor number.
struct Poller {
    maker: u32,
    watches: BTreeMap<RawFd, Watched>,
}

/// A world's pollers, by descriptor number.
#[derive(Default)]
pub(crate) struct Pollers(Mutex<BTreeMap<RawFd, Poller>>);

impl Pollers {
    fn lock(&self) -> MutexGuard<'_, BTreeMap<RawFd, Poller>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl SimKernel {
    /// `epoll_create1(2)`.
    pub(super) fn poller_made(&self) -> io::Result<OwnedFd> {
        let fd = Linux.epoll_create1()?;
        let poller = Poller {
            maker: process::id(),
            watches: BTreeMap::new(),
        };
        self.process().pollers.lock().insert(fd.as_raw_fd(), poller);
        Ok(self.hold(fd, "descriptor"))
    }

    /// `epoll_ctl(2)`: the kernel is given the descriptor's number as its data, which finds the
    /// program's token.
    pub(super) fn poller_changed(&self, epfd: BorrowedFd<'_>, op: EpollCtl, fd: BorrowedFd<'_>, events: u32, token: u64) -> io::Result<()> {
        if let Some(what) = self.never_ready(fd) {
            return Err(io::Error::new(io::ErrorKind::Unsupported, format!("a wait on an {what} descriptor")));
        }
        let n = fd.as_raw_fd();
        Linux.epoll_ctl(epfd, op, fd, events, u64::from(n.cast_unsigned()))?;
        let mut pollers = self.process().pollers.lock();
        if let Some(p) = pollers.get_mut(&epfd.as_raw_fd()) {
            match op {
                EpollCtl::Delete => p.watches.remove(&n),
                _ => p.watches.insert(n, Watched { events, token }),
            };
        }
        Ok(())
    }
}

impl SimOs {
    /// Makes the rings that poller `epfd` watches readable if something of theirs is due; the
    /// next instant at which one's is.
    fn poller_rings(&self, epfd: BorrowedFd<'_>) -> Option<Timestamp> {
        let watched: Vec<RawFd> = self.process.pollers.lock().get(&epfd.as_raw_fd()).map_or_else(Vec::new, |p| p.watches.keys().copied().collect());
        self.kernel().rings_told(watched)
    }

    /// The events ready now, as the program sees them, and whether one was hidden from it.
    fn poller_looked(&self, epfd: BorrowedFd<'_>, room: usize) -> io::Result<(Vec<Event>, bool)> {
        let mut found = vec![libc::epoll_event { events: 0, u64: 0 }; room.min(MOST)];
        let n = raw::epoll_look(epfd, &mut found)?;
        let watches = match self.process.pollers.lock().get(&epfd.as_raw_fd()) {
            Some(p) => p.watches.clone(),
            None => BTreeMap::new(),
        };
        let (mut events, mut hidden) = (Vec::with_capacity(n), false);
        for e in &found[..n] {
            let (data, bits) = (e.u64, e.events);
            let fd = RawFd::try_from(data).unwrap_or(-1);
            let Some(w) = watches.get(&fd) else { continue };
            let mut one = [libc::pollfd {
                fd,
                events: low(w.events),
                revents: low(bits),
            }];
            let hides = self.kernel().polled(&mut one, 1).1;
            hidden |= hides;
            if hides && one[0].revents == 0 && w.events & ONCE_TOLD != 0 {
                // The kernel has told it once and would not again.
                raw::epoll_again(epfd, fd, *e, w.events);
            }
            if one[0].revents != 0 {
                events.push(Event::new(Token(w.token), readiness(one[0].revents)));
            }
        }
        Ok((events, hidden))
    }

    /// `poller_wait` (`deadline` `None`: a look) and `poller_wait_by`.
    #[track_caller]
    pub(super) fn poller_waited<'e>(&self, call: &'static str, p: &LibcPoller<SimKernel>, events: &'e mut [Event], deadline: Option<Timestamp>) -> io::Result<Option<&'e [Event]>> {
        let epfd = p.as_fd();
        let (forked, idle) = {
            let pollers = self.process.pollers.lock();
            let poller = pollers.get(&epfd.as_raw_fd());
            (poller.is_some_and(|p| p.maker != process::id()), poller.is_none_or(|p| p.watches.is_empty()))
        };
        if forked {
            return Err(io::Error::other(Forked));
        }
        if events.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "no room for an event"));
        }
        if idle && !run::scheduled() && deadline.is_some_and(|d| self.never_passes(d)) {
            panic!("{}", wait_refusal("os.poller_wait_by", "the poller watches no descriptor, so none can become ready"));
        }
        self.enter(call, String::new)?;
        let room = events.len();
        let mut waited = Waited::default();
        let answer = match deadline {
            Some(deadline) if run::scheduled() => {
                let looked = RefCell::new(Ok((Vec::new(), false)));
                self.look_until(deadline, "os.poller_wait_by", &|| self.poller_rings(epfd), &|| {
                    *looked.borrow_mut() = self.poller_looked(epfd, room);
                    !matches!(&*looked.borrow(), Ok((found, _)) if found.is_empty())
                });
                looked.into_inner().map(|(found, _)| found)
            }
            _ => loop {
                waited.again(&self.process, "os.poller_wait_by");
                let passed = deadline.is_none_or(|d| self.process.machine.clock.now_unobserved() >= d);
                self.poller_rings(epfd);
                match self.poller_looked(epfd, room) {
                    Ok((found, hidden)) if found.is_empty() && !passed => {
                        let mut one = [libc::pollfd {
                            fd: epfd.as_raw_fd(),
                            events: libc::POLLIN,
                            revents: 0,
                        }];
                        if hidden {
                            thread::sleep(RECHECK);
                        } else if let Err(e) = raw::poll(&mut one, Some(RECHECK)) {
                            break Err(e);
                        }
                    }
                    other => break other.map(|(found, _)| found),
                }
            },
        };
        let line = match &answer {
            Ok(found) => found.iter().map(|e| format!("{}:{:?}", e.token().0, e.readiness())).collect::<Vec<_>>().join(" "),
            Err(e) => errno_name(e),
        };
        self.process.journal.record_text("os", call, if line.is_empty() { String::from("nothing yet") } else { line });
        let found = answer?;
        for (slot, e) in events.iter_mut().zip(&found) {
            *slot = *e;
        }
        Ok((!found.is_empty()).then(|| &events[..found.len()]))
    }
}

/// `epoll`'s bits that `poll` has too: the same numbers.
fn low(events: u32) -> i16 {
    const SHARED: u32 = 0x3fff;
    i16::try_from(events & SHARED).unwrap_or(0)
}
