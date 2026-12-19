//! What a world knows of its program's signals: each one's action, the subscriptions, each
//! thread's mask, and what waits behind a mask. A delivery is made on the thread that sends, so
//! a run's order of events is the program's own, and no real signal is sent to the test process.

use core::{
    mem,
    num::NonZeroU32,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
};
use std::{
    collections::BTreeMap,
    io,
    os::fd::{AsFd as _, OwnedFd},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    vec::Vec,
};

use worldports::{MaskHow, SigAction, SigActionFlags, SigHandler, Signal, SignalSet};

use cleantest_process::kernel as raw;

/// One subscription, shared by the program's handle and the world's table.
pub(crate) struct Subscribed {
    sig: Signal,
    /// The deliveries not yet taken.
    count: AtomicU32,
    /// The world's end of its Unix pair: a byte sent on it makes the program's readable.
    event: OwnedFd,
}

impl Subscribed {
    /// Takes the deliveries counted since the last take.
    pub(crate) fn take(&self) -> Option<NonZeroU32> {
        NonZeroU32::new(self.count.swap(0, Ordering::AcqRel))
    }
}

/// What a delivery does to the program.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Effect {
    /// Nothing more: counted, ignored, or kept behind a mask.
    Nothing,
    /// The default action, which ends or stops the process.
    Default,
    /// The program's own handler runs, with this action.
    Runs(SigAction),
}

/// Whom a signal is sent to.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Target {
    /// The process: any thread that does not block it.
    Process,
    /// One thread, by its model TID.
    Thread(i32),
}

/// One thread's mask, and what was sent to it that the mask holds back.
#[derive(Clone, Copy, Default)]
struct Masked {
    blocked: SignalSet,
    pending: SignalSet,
}

#[derive(Default)]
struct State {
    /// The action of each signal whose action is not the default.
    actions: BTreeMap<i32, SigAction>,
    /// The signals the world catches for its subscriptions: caught from the first on, as the
    /// host's handler stays installed.
    caught: SignalSet,
    subscriptions: Vec<Arc<Subscribed>>,
    /// By model TID.
    threads: BTreeMap<i32, Masked>,
    /// Sent to the process while the sending thread blocked it.
    pending: SignalSet,
    /// Sent by another process: each handler runs at the process's next call.
    posted: Vec<(Signal, SigAction)>,
}

/// A world's signals.
#[derive(Default)]
pub(crate) struct SignalTable {
    state: Mutex<State>,
    /// Whether another process's signal waits for a handler to run.
    has_posted: AtomicBool,
}

impl SignalTable {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// A forked child's table: the parent's actions and the forking thread's mask (`tid`, known
    /// as `own` in the child), and neither its subscriptions nor what waits.
    pub(crate) fn forked(&self, tid: i32, own: i32) -> Self {
        let s = self.lock();
        let blocked = s.threads.get(&tid).map_or(SignalSet::EMPTY, |t| t.blocked);
        let state = State {
            actions: s.actions.clone(),
            caught: s.caught,
            threads: BTreeMap::from([(own, Masked { blocked, pending: SignalSet::EMPTY })]),
            ..State::default()
        };
        Self {
            state: Mutex::new(state),
            has_posted: AtomicBool::new(false),
        }
    }
    /// This table, held for a fork of the process by the calling thread.
    pub(crate) fn hold_for_fork(&self) -> impl Sized + '_ {
        self.lock()
    }
    /// Makes this table a forked child's, as [`SignalTable::forked`] makes a new one.
    pub(crate) fn fork_here(&self, tid: i32, own: i32) {
        let theirs = self.forked(tid, own);
        let state = mem::take(&mut *theirs.lock());
        *self.lock() = state;
    }
    /// Subscribes to `sig`, whose deliveries show through `event`.
    ///
    /// # Errors
    ///
    /// `AlreadyExists` when a handler of the program's owns the signal.
    pub(crate) fn subscribe(&self, sig: Signal, event: OwnedFd) -> io::Result<Arc<Subscribed>> {
        let mut s = self.lock();
        let handled = s.actions.get(&sig.raw()).is_some_and(|a| matches!(a.handler, SigHandler::Handler(_) | SigHandler::Action(_)));
        if handled {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "a handler not of this world owns the signal"));
        }
        s.actions.remove(&sig.raw());
        s.caught = s.caught.with(sig);
        let sub = Arc::new(Subscribed { sig, count: AtomicU32::new(0), event });
        s.subscriptions.push(Arc::clone(&sub));
        Ok(sub)
    }
    /// Ends `sub`. Its signal stays caught: one that arrives later ends nothing.
    pub(crate) fn unsubscribe(&self, sub: &Arc<Subscribed>) {
        self.lock().subscriptions.retain(|s| !Arc::ptr_eq(s, sub));
    }
    /// Whether the world catches `sig` for a subscription, made at any time.
    pub(crate) fn caught(&self, sig: Signal) -> bool {
        self.lock().caught.contains(sig)
    }
    /// The action of `sig`, replaced by `action` if one is given.
    pub(crate) fn action(&self, sig: Signal, action: Option<SigAction>) -> SigAction {
        let mut s = self.lock();
        let before = s.actions.get(&sig.raw()).copied().unwrap_or_else(|| SigAction::new(SigHandler::Default));
        if let Some(a) = action {
            s.actions.insert(sig.raw(), a);
            // An ignored signal that waited is gone, as `sigaction(2)` says.
            if matches!(a.handler, SigHandler::Ignore) {
                s.pending = s.pending.without(sig);
                for t in s.threads.values_mut() {
                    t.pending = t.pending.without(sig);
                }
            }
        }
        before
    }
    /// Sends `sig` to `to`, the caller being thread `me`.
    pub(crate) fn send(&self, sig: Signal, to: Target, me: i32) -> Effect {
        let mut s = self.lock();
        let thread = if let Target::Thread(t) = to { t } else { me };
        let held = s.threads.get(&thread).is_some_and(|t| t.blocked.contains(sig));
        // The world's own count for a subscription takes a process's signal on any thread, and
        // the harness's threads block none.
        if held && !(matches!(to, Target::Process) && s.caught.contains(sig)) {
            match to {
                Target::Process => s.pending = s.pending.with(sig),
                Target::Thread(t) => {
                    let m = s.threads.entry(t).or_default();
                    m.pending = m.pending.with(sig);
                }
            }
            return Effect::Nothing;
        }
        s.effect(sig)
    }
    /// Changes the mask of thread `me`, and answers the mask before and the signals it lets
    /// through, the lowest number first.
    pub(crate) fn mask(&self, how: MaskHow, set: SignalSet, me: i32) -> (SignalSet, Vec<Signal>) {
        let mut s = self.lock();
        let waiting = s.pending;
        let t = s.threads.entry(me).or_default();
        let before = t.blocked;
        let bits = match how {
            MaskHow::Block => before.bits() | set.bits(),
            MaskHow::Unblock => before.bits() & !set.bits(),
            _ => set.bits(),
        };
        // `KILL`, `STOP` and the two signals the C library keeps are never blocked.
        t.blocked = [libc::SIGKILL, libc::SIGSTOP, 32, 33]
            .into_iter()
            .fold(SignalSet::from_bits(bits), |b, n| b.without(Signal::from_raw(n)));
        let free = (t.pending.bits() | waiting.bits()) & !t.blocked.bits();
        t.pending = SignalSet::from_bits(t.pending.bits() & !free);
        s.pending = SignalSet::from_bits(waiting.bits() & !free);
        (before, (1..=64).map(Signal::from_raw).filter(|n| SignalSet::from_bits(free).contains(*n)).collect())
    }
    /// Keeps `sig`, which another process sent, for `action` to run at the process's next call.
    pub(crate) fn post(&self, sig: Signal, action: SigAction) {
        self.lock().posted.push((sig, action));
        self.has_posted.store(true, Ordering::Release);
    }
    /// Takes the signals other processes sent since the last take, with their handlers.
    pub(crate) fn take_posted(&self) -> Vec<(Signal, SigAction)> {
        if !self.has_posted.load(Ordering::Acquire) {
            return Vec::new();
        }
        self.has_posted.store(false, Ordering::Release);
        mem::take(&mut self.lock().posted)
    }
    /// What `sig` does now that nothing holds it back.
    pub(crate) fn arrives(&self, sig: Signal) -> Effect {
        self.lock().effect(sig)
    }
}

impl State {
    fn effect(&mut self, sig: Signal) -> Effect {
        if self.caught.contains(sig) {
            for sub in self.subscriptions.iter().filter(|s| s.sig == sig) {
                sub.count.fetch_add(1, Ordering::AcqRel);
                raw::nudge(sub.event.as_fd());
            }
            return Effect::Nothing;
        }
        let Some(action) = self.actions.get(&sig.raw()).copied() else {
            return default_of(sig);
        };
        match action.handler {
            SigHandler::Default => default_of(sig),
            SigHandler::Ignore => Effect::Nothing,
            SigHandler::Handler(_) | SigHandler::Action(_) => {
                if action.flags.contains(SigActionFlags::RESETHAND) {
                    self.actions.remove(&sig.raw());
                }
                Effect::Runs(action)
            }
        }
    }
}

/// The default action of `sig` (`signal(7)`): four are ignored, every other ends or stops the
/// process.
fn default_of(sig: Signal) -> Effect {
    if [libc::SIGCHLD, libc::SIGCONT, libc::SIGURG, libc::SIGWINCH].contains(&sig.raw()) {
        Effect::Nothing
    } else {
        Effect::Default
    }
}

#[cfg(test)]
mod tests {
    use std::vec;

    use worldports::{MaskHow, SigAction, SigHandler, Signal, SignalSet};

    use super::{Effect, SignalTable, Target};

    const ME: i32 = 4100;

    #[test]
    fn a_blocked_signal_arrives_once_when_the_thread_unblocks_it() {
        let t = SignalTable::default();
        let usr1 = SignalSet::EMPTY.with(Signal::USR1);
        assert_eq!(t.mask(MaskHow::Block, usr1, ME), (SignalSet::EMPTY, vec![]));
        assert!(matches!(t.send(Signal::USR1, Target::Thread(ME), ME), Effect::Nothing));
        assert!(matches!(t.send(Signal::USR1, Target::Process, ME), Effect::Nothing));
        assert_eq!(t.mask(MaskHow::Unblock, usr1, ME), (usr1, vec![Signal::USR1]), "sent twice, pending once");
        assert!(matches!(t.arrives(Signal::USR1), Effect::Default));
    }

    #[test]
    fn an_ignored_signal_does_nothing_and_kill_is_never_blocked() {
        let t = SignalTable::default();
        t.action(Signal::TERM, Some(SigAction::new(SigHandler::Ignore)));
        assert!(matches!(t.send(Signal::TERM, Target::Process, ME), Effect::Nothing));
        t.mask(MaskHow::Set, SignalSet::FULL, ME);
        let (mask, _) = t.mask(MaskHow::Block, SignalSet::EMPTY, ME);
        assert!(mask.contains(Signal::TERM) && !mask.contains(Signal::KILL));
    }
}
