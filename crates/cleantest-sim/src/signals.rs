//! `SimSignals`: a test world's signals. The sends, the masks and the program's own handlers are
//! `Host`'s typed calls (`LibcSignals`) over [`SimKernel`], whose rows deliver inside the world;
//! subscriptions are the world's own, so two worlds of one process never see each other's. No
//! real signal reaches the test process; one sent to a child the test started is real.

pub(crate) mod state;

use core::{fmt, mem, num::NonZeroU32};
use std::{
    format, io,
    os::fd::{AsFd as _, AsRawFd as _, BorrowedFd, OwnedFd},
    os::unix::net::UnixStream,
    process,
    string::String,
    sync::Arc,
};

use worldports::{AltStack, AsPidfd, Disposition, Forked, Leak, MaskHow, Pgid, Pid, SigAction, Signal, SignalSet, Signals, Tid, Timestamp};
use worldports_host::{HostDescriptor, Kernel as _, Leaked, LibcSignals};

use self::state::Subscribed;
use crate::{
    SimClock,
    descriptor::inner_pidfd,
    os::{SimKernel, SimOs, announce},
    sched::run,
    shm::errno_name,
};
use cleantest_process::kernel as raw;

/// `Host`'s signals over the world's kernel.
pub(crate) type InnerSignals = LibcSignals<SimClock, SimKernel>;

/// A test's signals: subscriptions, sends, masks, actions and handlers, each journaled and a
/// point a fault may fire on.
#[derive(Clone)]
pub struct SimSignals {
    inner: InnerSignals,
    os: SimOs,
}

impl fmt::Debug for SimSignals {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimSignals").finish_non_exhaustive()
    }
}

/// A test world's subscription to one signal: readable while a delivery waits to be taken.
pub struct SimSubscription {
    sub: Arc<Subscribed>,
    sig: Signal,
    /// One end of a Unix pair, readable while a delivery waits; `None` once leaked.
    fd: Option<OwnedFd>,
    /// The process that made it.
    maker: u32,
    kernel: SimKernel,
}

impl SimSubscription {
    /// The descriptor, for the process that subscribed.
    fn event(&self) -> io::Result<BorrowedFd<'_>> {
        match &self.fd {
            Some(fd) if self.maker == process::id() => Ok(fd.as_fd()),
            _ => Err(io::Error::other(Forked)),
        }
    }
    pub(crate) fn host_descriptor(&self) -> HostDescriptor<'_> {
        self.event().map_or(HostDescriptor::FOREIGN, HostDescriptor::new)
    }
}

impl fmt::Debug for SimSubscription {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SimSubscription({})", self.sig)
    }
}

impl Drop for SimSubscription {
    fn drop(&mut self) {
        let Some(fd) = self.fd.take() else { return };
        if self.maker != process::id() {
            // The parent's: a forked child ends nothing of it, and closes its own copy alone.
            drop(fd);
            return;
        }
        self.kernel.process().signals.unsubscribe(&self.sub);
        let _ = self.kernel.close(fd);
    }
}

impl Leak for SimSubscription {
    #[track_caller]
    fn leak(mut self) {
        if let Some(fd) = self.fd.take() {
            self.kernel.leak(Leaked::Subscription {
                signal: self.sig,
                eventfd: fd.as_fd(),
            });
            mem::forget(fd);
        }
    }
}

impl SimSignals {
    pub(crate) fn new(os: &SimOs) -> Self {
        Self {
            inner: LibcSignals::with_kernel(os.clock().clone(), os.kernel().clone()),
            os: os.clone(),
        }
    }
    fn kernel(&self) -> &SimKernel {
        self.os.kernel()
    }
    /// Whether the world catches `sig` for a subscription.
    fn caught(&self, sig: Signal) -> bool {
        self.kernel().process().signals.caught(sig)
    }
    /// A send's answer, once the handlers it let through on this thread have run.
    #[track_caller]
    fn sent<T>(&self, answer: io::Result<T>) -> io::Result<T> {
        self.kernel().run_handlers()?;
        answer
    }
    /// Journals the answer of a call of the world's own.
    fn told<T>(&self, call: &'static str, what: &str, answer: io::Result<T>, shown: impl FnOnce(&T) -> String) -> io::Result<T> {
        let end = match &answer {
            Ok(v) => shown(v),
            Err(e) => format!(" {}", errno_name(e)),
        };
        self.kernel().process().journal.record_text("signals", call, format!("{what}{end}"));
        answer
    }
    /// `AlreadyExists` for a signal subscriptions rely on, its call journaled; `None` otherwise.
    #[track_caller]
    fn taken<T>(&self, call: &'static str, sig: Signal) -> Option<io::Result<T>> {
        self.caught(sig).then(|| {
            self.os.enter_of("signals", call, || format!("{sig}"))?;
            let refused = Err(io::Error::new(io::ErrorKind::AlreadyExists, "the signal is subscribed to"));
            self.told(call, &format!("{sig}"), refused, |_| String::new())
        })
    }
    fn subscribed(&self, sig: Signal) -> io::Result<SimSubscription> {
        let refused = match sig.raw() {
            1..=31 | 34..=64 => None,
            _ => Some("not a signal a program may handle"),
        };
        let refused = refused.or(match sig {
            Signal::KILL | Signal::STOP => Some("KILL and STOP cannot be caught or ignored"),
            Signal::SEGV | Signal::BUS | Signal::FPE | Signal::ILL => Some("a fault signal is a crash, not a message"),
            _ => None,
        });
        if let Some(why) = refused {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, why));
        }
        let (ours, theirs) = UnixStream::pair()?;
        let fd = self.kernel().hold(theirs.into(), "descriptor");
        match self.kernel().process().signals.subscribe(sig, ours.into()) {
            Ok(sub) => Ok(SimSubscription {
                sub,
                sig,
                fd: Some(fd),
                maker: process::id(),
                kernel: self.kernel().clone(),
            }),
            Err(e) => {
                let _ = self.kernel().close(fd);
                Err(e)
            }
        }
    }
    /// What has arrived on `sub`: its descriptor is cleared first, so a delivery in between
    /// leaves it readable.
    fn taken_from(&self, sub: &SimSubscription) -> io::Result<Option<NonZeroU32>> {
        raw::drained(sub.event()?);
        Ok(sub.sub.take())
    }
}

/// A receive's end, as its journal line shows it.
fn arrived(n: &Option<NonZeroU32>) -> String {
    n.map_or_else(|| " nothing yet".into(), |n| format!(" {n}"))
}

impl Signals for SimSignals {
    type Subscription = SimSubscription;

    #[track_caller]
    fn subscribe(&self, sig: Signal) -> io::Result<SimSubscription> {
        self.os.enter_of("signals", "subscribe", || format!("{sig}"))?;
        self.told("subscribe", &format!("{sig}"), self.subscribed(sig), |_| String::new())
    }
    #[track_caller]
    fn recv(&self, sub: &SimSubscription) -> io::Result<Option<NonZeroU32>> {
        self.os.enter_of("signals", "recv", || format!("{}", sub.sig))?;
        run::answered(self.told("recv", &format!("{}", sub.sig), self.taken_from(sub), arrived))
    }
    #[track_caller]
    fn recv_by(&self, sub: &SimSubscription, deadline: Timestamp) -> io::Result<Option<NonZeroU32>> {
        self.os.enter_of("signals", "recv_by", || format!("{}", sub.sig))?;
        let answer = sub.event().and_then(|fd| {
            let mut one = [libc::pollfd {
                fd: fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            }];
            loop {
                if let Some(n) = self.taken_from(sub)? {
                    return Ok(Some(n));
                }
                if self.os.ppoll(&mut one, Some(deadline))? == 0 {
                    return Ok(None);
                }
            }
        });
        self.told("recv_by", &format!("{}", sub.sig), answer, arrived)
    }
    #[track_caller]
    fn disposition(&self, sig: Signal) -> io::Result<Disposition> {
        if self.caught(sig) {
            self.os.enter_of("signals", "disposition", || format!("{sig}"))?;
            return self.told("disposition", &format!("{sig}"), Ok(Disposition::Subscribed), |d| format!(" {d:?}"));
        }
        let _call = announce("signals.disposition", || format!("{sig}"));
        self.inner.disposition(sig)
    }
    #[track_caller]
    fn ignore(&self, sig: Signal) -> io::Result<()> {
        if let Some(refused) = self.taken("ignore", sig) {
            return refused;
        }
        let _call = announce("signals.ignore", || format!("{sig}"));
        self.inner.ignore(sig)
    }
    #[track_caller]
    fn kill(&self, pid: Pid, sig: Signal) -> io::Result<()> {
        let _call = announce("signals.kill", || format!("{} {sig:?}", pid.as_raw()));
        self.sent(self.inner.kill(pid, sig))
    }
    #[track_caller]
    fn killpg(&self, pgid: Pgid, sig: Signal) -> io::Result<()> {
        let _call = announce("signals.killpg", || format!("{} {sig}", pgid.as_raw()));
        self.sent(self.inner.killpg(pgid, sig))
    }
    #[track_caller]
    fn pidfd_send_signal(&self, target: &(impl AsPidfd<Self> + ?Sized), sig: Signal) -> io::Result<()> {
        let _call = announce("signals.pidfd_send_signal", || format!("{sig}"));
        self.sent(self.inner.pidfd_send_signal(&inner_pidfd(target), sig))
    }
    #[track_caller]
    fn tgkill(&self, tid: Tid, sig: Signal) -> io::Result<()> {
        let _call = announce("signals.tgkill", || format!("{} {sig}", tid.as_raw()));
        self.sent(self.inner.tgkill(tid, sig))
    }
    #[track_caller]
    fn raise(&self, sig: Signal) -> io::Result<()> {
        let _call = announce("signals.raise", || format!("{sig}"));
        self.sent(self.inner.raise(sig))
    }
    #[track_caller]
    fn pthread_sigmask(&self, how: MaskHow, set: SignalSet) -> io::Result<SignalSet> {
        let _call = announce("signals.pthread_sigmask", || format!("{how:?} {set:?}"));
        self.sent(self.inner.pthread_sigmask(how, set))
    }
    #[track_caller]
    unsafe fn sigaction(&self, sig: Signal, action: SigAction) -> io::Result<SigAction> {
        if let Some(refused) = self.taken("sigaction", sig) {
            return refused;
        }
        let _call = announce("signals.sigaction", || format!("{sig}"));
        // SAFETY: the caller upholds this method's `# Safety`, the inner call's.
        unsafe { self.inner.sigaction(sig, action) }
    }
    #[track_caller]
    unsafe fn sigaltstack(&self, stack: Option<AltStack<'_>>) -> io::Result<()> {
        let _call = announce("signals.sigaltstack", || if stack.is_some() { "a stack".into() } else { "none".into() });
        // SAFETY: the caller upholds this method's `# Safety`, the inner call's.
        unsafe { self.inner.sigaltstack(stack) }
    }
}
