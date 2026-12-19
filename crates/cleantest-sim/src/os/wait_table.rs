//! `SimOs`'s waits in a single-process world: a futex wait is the real futex, woken by a real
//! wake, its deadline read on the world's clock (rechecked every millisecond of real time, so a
//! test's `advance` past the deadline ends it); a spin wait yields while it spins. The wait
//! table that parks a participant idle, so an advance need not wait for it, belongs to a world of
//! several processes.

use core::{
    cell::RefCell,
    num::{NonZeroU32, NonZeroUsize},
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};
use std::{
    format, io,
    os::fd::{AsRawFd, BorrowedFd},
    string::String,
    sync::{PoisonError, Weak},
    thread,
    vec::Vec,
};

use worldports::{ExitStatus, Interest, Pid, PollEntry, Readiness, Timestamp, WaitEnd, Watched};

use super::{SimOs, children::wait_refusal, errno_name, kernel::signal_name as kernel_signal_name};
use crate::{
    Process, running_threads,
    sched::{
        core::{Wait, Woke},
        run,
        words::Words,
    },
};
use cleantest_process::kernel::{self as raw, FutexKey, wait_end};

/// How long one real wait lasts before the world's clock is read again.
const RECHECK: Duration = Duration::from_millis(1);
/// A look that does not wait.
const NOW: Duration = Duration::ZERO;

/// A wait outside a scheduled run, as it looks again and again: a child of the world that died
/// unasked ends it, since the child may be what it waits for.
#[derive(Default)]
pub(crate) struct Waited(u32);

impl Waited {
    /// How many looks, each about a millisecond of real time, before the children are looked at,
    /// and between one such look and the next.
    const LOOKS: u32 = 1000;

    /// One look that found nothing.
    ///
    /// # Panics
    ///
    /// When a child of `process`'s world has died, naming it and how, and no test has asked.
    #[track_caller]
    pub(crate) fn again(&mut self, process: &Process, entry: &str) {
        self.0 += 1;
        if !self.0.is_multiple_of(Self::LOOKS) {
            return;
        }
        let children: Vec<_> = process.children.lock().unwrap_or_else(PoisonError::into_inner).iter().filter_map(Weak::upgrade).collect();
        if let Some(how) = children.iter().find_map(|c| c.died()) {
            panic!("`{entry}` still waits, and {how}");
        }
    }
}

/// Which waiters of a futex word a wait or wake is for: every one (the plain pair), or those
/// whose mask shares a bit with its own (`FUTEX_WAIT_BITSET`, `FUTEX_WAKE_BITSET`).
#[derive(Clone, Copy)]
pub(super) enum Mask {
    /// The plain wait and wake, which match every mask.
    Any,
    /// A masked wait or wake.
    Bits(NonZeroU32),
}
impl Mask {
    /// The mask as the kernel takes it: every bit for the plain pair (`FUTEX_BITSET_MATCH_ANY`).
    const fn bits(self) -> u32 {
        match self {
            Self::Any => u32::MAX,
            Self::Bits(m) => m.get(),
        }
    }
    /// The call's name in the journal and the fault table.
    const fn wait_call(self) -> &'static str {
        match self {
            Self::Any => "futex_wait_by",
            Self::Bits(_) => "futex_wait_bitset_by",
        }
    }
    /// The call's catalogue entry.
    const fn wait_entry(self) -> &'static str {
        match self {
            Self::Any => "os.futex_wait_by",
            Self::Bits(_) => "os.futex_wait_bitset_by",
        }
    }
    /// See [`Mask::wait_call`].
    const fn wake_call(self) -> &'static str {
        match self {
            Self::Any => "futex_wake",
            Self::Bits(_) => "futex_wake_bitset",
        }
    }
    /// The mask in a journal line: nothing for the plain pair.
    fn shown(self) -> String {
        match self {
            Self::Any => String::new(),
            Self::Bits(m) => format!(" mask {:#x}", m.get()),
        }
    }
}

/// The descriptor number `entry` names; `-1` for a descriptor another world made, which names
/// nothing here and which `ppoll` skips.
fn raw_fd(entry: &PollEntry<'_, SimOs>) -> i32 {
    entry.descriptor().as_descriptor().fd().map_or(-1, |fd| fd.as_raw_fd())
}

/// What `ppoll` is asked to report for `interest`.
pub(crate) fn poll_events(interest: Interest) -> i16 {
    let mut events = 0;
    for (asked, bits) in [(Interest::READABLE, libc::POLLIN), (Interest::WRITABLE, libc::POLLOUT), (Interest::PRIORITY, libc::POLLPRI)] {
        if interest.contains(asked) {
            events |= bits;
        }
    }
    events
}

/// What `ppoll` reported, as readiness.
pub(crate) fn readiness(revents: i16) -> Readiness {
    let mut ready = Readiness::empty();
    for (bits, is) in [
        (libc::POLLIN, Readiness::READABLE),
        (libc::POLLOUT, Readiness::WRITABLE),
        (libc::POLLPRI, Readiness::PRIORITY),
        (libc::POLLERR | libc::POLLNVAL, Readiness::ERROR),
        (libc::POLLHUP, Readiness::HANGUP),
        (libc::POLLRDHUP, Readiness::READ_CLOSED),
    ] {
        if revents & bits != 0 {
            ready = ready | is;
        }
    }
    ready
}

impl SimOs {
    /// Whether no advance will ever reach `deadline` on this world's clock: a deadline that is
    /// not "never" on a clock nothing moves.
    pub(super) fn never_passes(&self, deadline: Timestamp) -> bool {
        deadline != Timestamp::MAX && self.process.machine.clock.deadline_never_passes(deadline)
    }
    #[track_caller]
    pub(super) fn wait_masked(&self, word: &AtomicU32, expected: u32, mask: Mask, deadline: Timestamp) -> Option<WaitEnd> {
        let call = mask.wait_call();
        if !run::scheduled() && word.load(Ordering::Acquire) == expected && self.never_passes(deadline) && alone_on(word, self.process.threads_at_join.load(Ordering::Relaxed)) {
            panic!(
                "{}",
                wait_refusal(mask.wait_entry(), "the word is in this process's private memory and no thread the child started runs to wake it")
            );
        }
        if let Err(e) = self.enter(call, || format!("{:p} {expected}{}", word, mask.shown())) {
            return wait_end(&e);
        }
        let mut waited = Waited::default();
        let r = loop {
            waited.again(&self.process, mask.wait_entry());
            if word.load(Ordering::Acquire) != expected {
                break Some(WaitEnd::Changed);
            }
            if run::scheduled() {
                // The scheduler's wait: a wake of this word in the run whose mask shares a bit
                // with this wait's ends it, or the deadline.
                let at = FutexKey::of(core::ptr::from_ref(word).addr());
                let _ = run::with_core(|core, me| core.futex_mask(me, mask.bits()));
                let woke = run::block_if(Wait::Futex(at), self.process.machine.clock.run_time(deadline), mask.wait_entry(), |_, _| {
                    word.load(Ordering::Acquire) == expected
                });
                break (woke == Woke::Granted).then_some(WaitEnd::Woken);
            }
            if self.process.machine.clock.now_unobserved() >= deadline {
                break None;
            }
            match raw::futex_wait_bitset(word, expected, mask.bits(), RECHECK) {
                Ok(()) => break Some(WaitEnd::Woken),
                Err(e) => match wait_end(&e) {
                    None => {}
                    other => break other,
                },
            }
        };
        let shown = r.map_or_else(|| String::from("TimedOut"), |end| format!("{end:?}"));
        self.process.journal.record_text("os", call, format!("{:p} {expected}{} {shown}", word, mask.shown()));
        r
    }
    #[track_caller]
    pub(super) fn wake_masked(&self, word: &AtomicU32, n: u32, mask: Mask) -> u32 {
        let call = mask.wake_call();
        if self.enter(call, || format!("{:p} {n}{}", word, mask.shown())).is_err() {
            return 0;
        }
        let key = FutexKey::of(core::ptr::from_ref(word).addr());
        let scheduled = run::with_core(|core, me| {
            let woken = core.futex_wake(key, n, mask.bits());
            core.changed(Some(me), false);
            woken
        });
        let threads = scheduled.unwrap_or_else(|| raw::futex_wake_bitset(word, n, mask.bits()));
        // A wait in a ring matches every mask, as the plain wait does.
        let woken = threads + self.process.machine.ring_model.futexes().wake(key, n.saturating_sub(threads));
        self.process.journal.record_text("os", call, format!("{:p} {n}{} woke {woken}", word, mask.shown()));
        woken
    }
    /// The real `ppoll` of `fds`, in waits of at most a millisecond of real time, the deadline
    /// read on the world's clock between them, so a test's `advance` past the deadline ends it;
    /// once the deadline has passed, one look that does not wait. `None` for the deadline is a
    /// look alone. Journals nothing: the wait of a call that journals its own line.
    pub(crate) fn ppoll(&self, fds: &mut [libc::pollfd], deadline: Option<Timestamp>) -> io::Result<usize> {
        if let (true, Some(deadline)) = (run::scheduled(), deadline) {
            // The scheduler's wait: the thread looks again whenever a part was called.
            let numbers: Vec<_> = fds.iter().map(|p| p.fd).collect();
            let looked = RefCell::new((fds, Ok(0)));
            self.look_until(deadline, "os.poll_by", &|| self.kernel().rings_told(numbers.iter().copied()), &|| {
                let mut looked = looked.borrow_mut();
                let found = raw::poll(looked.0, Some(NOW)).map(|n| self.kernel().polled(looked.0, n).0);
                looked.1 = found;
                !matches!(looked.1, Ok(0))
            });
            return looked.into_inner().1;
        }
        let mut waited = Waited::default();
        loop {
            waited.again(&self.process, "os.poll_by");
            let expired = deadline.is_none_or(|d| self.process.machine.clock.now_unobserved() >= d);
            self.kernel().rings_told(fds.iter().map(|p| p.fd));
            match raw::poll(fds, Some(if expired { NOW } else { RECHECK })) {
                Ok(n) => {
                    let (n, hidden) = self.kernel().polled(fds, n);
                    if n > 0 || expired {
                        break Ok(n);
                    }
                    if hidden {
                        thread::sleep(RECHECK);
                    }
                }
                Err(e) => break Err(e),
            }
        }
    }
    /// A scheduled run's wait until `ready` or `deadline`, which stops at each instant `told`
    /// names, where a ring waited on has something due. On the machine's clock a descriptor may
    /// be the machine's, which tells nobody: the thread looks again at intervals.
    pub(super) fn look_until(&self, deadline: Timestamp, call: &str, told: &dyn Fn() -> Option<Timestamp>, ready: &dyn Fn() -> bool) {
        while self.process.machine.clock.is_machine() {
            let due = told();
            let left = deadline.saturating_since(self.process.machine.clock.now_unobserved());
            if ready() || left.is_zero() {
                return;
            }
            let next = due.map_or(RECHECK, |at| at.saturating_since(self.process.machine.clock.now_unobserved()));
            run::outside(call, || thread::sleep(next.min(RECHECK).min(left)));
        }
        loop {
            let until = told().map_or(deadline, |t| t.min(deadline));
            let found = run::block_until(self.process.machine.clock.run_time(until), call, &|| {
                told();
                ready()
            });
            if found || until == deadline {
                return;
            }
        }
    }
    /// `poll` and `poll_by` (`call` names which): [`SimOs::ppoll`], journaled.
    #[track_caller]
    pub(super) fn poll_until(&self, call: &'static str, entries: &mut [PollEntry<'_, Self>], deadline: Option<Timestamp>) -> io::Result<Option<NonZeroUsize>> {
        let detail = |entries: &[PollEntry<'_, Self>]| entries.iter().map(|e| format!("{}:{:?}", raw_fd(e), e.interest)).collect::<Vec<_>>().join(" ");
        if entries.iter().any(|e| e.interest.contains(Interest::EDGE)) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a poll reports levels: edges are a poller's"));
        }
        if deadline.is_some_and(|d| self.never_passes(d)) && entries.iter().all(|e| raw_fd(e) < 0) {
            panic!("{}", wait_refusal("os.poll_by", "it polls no descriptor this process holds, so none can become ready"));
        }
        if let Some((e, what)) = entries.iter().find_map(|e| Some((e, self.kernel().never_ready(e.descriptor().as_descriptor().fd().ok()?)?))) {
            let msg = format!("{call} on an {what} descriptor ({})", raw_fd(e));
            let _ = self.process.journal.decline(
                "os",
                msg,
                "nothing in a test world makes the descriptor of an AF_XDP socket readable: poll its rings instead of waiting on it".into(),
                core::panic::Location::caller(),
            );
            return Err(io::Error::new(io::ErrorKind::Unsupported, "a wait on an AF_XDP socket"));
        }
        self.enter(call, || detail(entries))?;
        let mut raw_fds: Vec<libc::pollfd> = entries
            .iter()
            .map(|e| libc::pollfd {
                fd: raw_fd(e),
                events: poll_events(e.interest),
                revents: 0,
            })
            .collect();
        let r = self.ppoll(&mut raw_fds, deadline);
        for (e, p) in entries.iter_mut().zip(&raw_fds) {
            e.readiness = readiness(p.revents);
        }
        let line = match &r {
            Ok(n) => format!("{} ready {n}", detail(entries)),
            Err(e) => format!("{} {}", detail(entries), errno_name(e)),
        };
        self.process.journal.record_text("os", call, line);
        r.map(NonZeroUsize::new)
    }
    /// `net.poll` and `net.poll_by` (`call` names which) of one socket, journaled by `shown`.
    #[track_caller]
    pub(crate) fn poll_socket(&self, call: &'static str, fd: BorrowedFd<'_>, shown: &str, interest: Interest, deadline: Option<Timestamp>) -> io::Result<Option<Readiness>> {
        if interest.contains(Interest::EDGE) {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "a poll reports levels: edges are a poller's"));
        }
        if self.kernel().never_ready(fd).is_some() {
            return Err(io::Error::new(io::ErrorKind::Unsupported, "a wait on an AF_XDP socket"));
        }
        self.enter_of("net", call, || format!("{shown} {interest:?}"))?;
        let mut one = [libc::pollfd {
            fd: fd.as_raw_fd(),
            events: poll_events(interest),
            revents: 0,
        }];
        let r = self.ppoll(&mut one, deadline);
        let ready = readiness(one[0].revents);
        let line = match &r {
            Ok(0) => format!("{shown} {interest:?} nothing yet"),
            Ok(_) => format!("{shown} {ready:?}"),
            Err(e) => format!("{shown} {}", errno_name(e)),
        };
        self.process.journal.record_text("net", call, line);
        r.map(|n| (n > 0).then_some(ready))
    }
    /// A spin wait: until `done` answers or the deadline passes on the world's clock. In a scheduled
    /// run a thread that names the words it `watches` is blocked until one of them changes; one that
    /// names none yields the CPU between looks.
    #[track_caller]
    pub(super) fn spin<T>(&self, call: &'static str, watches: &[Watched<'_>], deadline: Timestamp, mut done: impl FnMut() -> Option<T>) -> Option<T> {
        if self.enter(call, String::new).is_err() {
            return None;
        }
        let clock = &self.process.machine.clock;
        let r = loop {
            // Before `done` looks, so that a store it misses differs from what was seen.
            let seen = if run::simulated() { Words::read(watches) } else { None };
            if let Some(answer) = done() {
                break Some(answer);
            }
            if deadline != Timestamp::MAX && clock.now_unobserved() >= deadline {
                break None;
            }
            if let Some(seen) = seen {
                run::await_change(seen, clock.run_time(deadline), "os.spin_until_by");
            } else if run::scheduled() {
                run::spin(Some(clock.run_time(deadline)), "os.spin_until_by");
            } else {
                self.process.machine.cards.spin();
                thread::yield_now();
            }
        };
        run::spin(None, call);
        self.process.journal.record_text("os", call, String::new());
        r
    }
    /// `waitpid_wall_by`: looks at the helper every millisecond of real time until it has ended
    /// or the deadline has passed on the world's clock; a helper a signal ended is journaled by
    /// its signal after the wait's own line.
    #[track_caller]
    pub(super) fn wait_helper(&self, pid: Pid, deadline: Timestamp) -> io::Result<Option<ExitStatus>> {
        self.enter("waitpid_wall_by", || format!("Pid({})", pid.as_raw()))?;
        let r = loop {
            match raw::wait4(pid) {
                Ok(None) if self.process.machine.clock.now_unobserved() < deadline => thread::sleep(RECHECK),
                other => break other,
            }
        };
        let line = match &r {
            Ok(_) => format!("Pid({})", pid.as_raw()),
            Err(e) => format!("Pid({}) {}", pid.as_raw(), errno_name(e)),
        };
        self.process.journal.record_text("os", "waitpid_wall_by", line);
        if let Ok(Some(ExitStatus::Signalled(s))) = r {
            self.process.journal.record_text("os", "clone_vm", format!("helper signalled {}", kernel_signal_name(s)));
        }
        r
    }
}

/// Whether nothing but this thread could wake a futex wait on `word`: the process runs no thread
/// beyond the `joined` it ran when it joined the world as a child (the harness's and the fakes',
/// none of which touches a verb's words), and the word's page is private (`/proc/self/maps`), so
/// no other process shares it. A thread the verb started may wake it, so any thread past `joined`
/// counts as not alone; so does `joined` unknown (`0`) or an unreadable file: a doubt never refuses.
fn alone_on(word: &AtomicU32, joined: u32) -> bool {
    let at = core::ptr::from_ref(word).addr();
    let alone = joined > 0 && running_threads().is_some_and(|n| n <= joined);
    alone
        && std::fs::read_to_string("/proc/self/maps").is_ok_and(|m| {
            m.lines().any(|l| {
                let mut f = l.split_whitespace();
                let range = f.next().and_then(|r| r.split_once('-'));
                let perms = f.next().unwrap_or("");
                range.is_some_and(|(a, b)| usize::from_str_radix(a, 16).is_ok_and(|a| a <= at) && usize::from_str_radix(b, 16).is_ok_and(|b| at < b)) && perms.ends_with('p')
            })
        })
}

#[cfg(test)]
mod tests {
    use super::readiness;
    use worldports::Readiness;

    /// What the host's own world answers for a number that names no file.
    #[test]
    fn a_descriptor_that_is_not_open_is_ready_with_an_error() {
        assert_eq!(readiness(libc::POLLNVAL), Readiness::ERROR);
    }
}
