//! The timeline a `SimClock`'s clones share: its timers in firing order, the counted threads,
//! and the thread-local registrations that tie a thread to the clocks it counts on.

use core::cell::Cell;
use std::{
    boxed::Box,
    cell::RefCell,
    format,
    string::String,
    sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, Weak, atomic::AtomicBool},
    task::Waker,
    thread::{self, ThreadId},
    thread_local,
    vec::Vec,
};

use worldports::Timestamp;

use super::{
    SimClock,
    pace::{Pace, RunTime, Wall},
};
use crate::{clock::machine, device::Cards};

/// The scenario runner's hook (see `SimClock::set_hook`): what the step waits for ("waits
/// on the clock until …", "joins thread `w`, which waits on the clock"), and the flag set
/// when that wait ends (see [`SimClock::wait_fired`]).
pub(super) type Hook = Box<dyn FnMut(&str, &AtomicBool)>;

/// A thread started through `Spawn`, as its joiner sees it. Both flags change only
/// under the timeline's lock.
#[doc(hidden)]
#[derive(Debug, Default)]
pub struct Joined {
    /// The thread has finished.
    pub(super) done: AtomicBool,
    /// A thread that counts on the clock is parked joining it: the exit counts it running
    /// again, as a fired deadline does a sleeper.
    pub(super) joiner: AtomicBool,
}

pub(super) enum Kind {
    /// An async sleep: its waker, and the scenario step whose poll registered it (0: none).
    Task(Option<Waker>, u64),
    /// A thread parked in `sleep_by`.
    Thread,
    /// The scenario runner's own thread, in a sync step: its hook drives the script. The
    /// step's token (0: none).
    Hooked(u64),
}

pub(super) struct Timer {
    pub(super) at: Timestamp,
    /// At one deadline, threads started through `Spawn` wake in their start order
    /// (their rank), so a tie does not depend on which thread reached its wait first.
    pub(super) rank: u64,
    pub(super) seq: u64,
    pub(super) kind: Kind,
    pub(super) fired: Arc<AtomicBool>,
}

impl Timer {
    /// The order at one deadline: threads started through `Spawn`, in start order;
    /// then the waits of scenario steps, in the order the steps were sent (the step's
    /// token), however many times a step waited before; then everything else, in
    /// registration order.
    pub(super) fn key(&self) -> (Timestamp, u8, u64, u64) {
        let (class, sub) = match &self.kind {
            Kind::Thread if self.rank != u64::MAX => (0, self.rank),
            Kind::Task(_, s) | Kind::Hooked(s) if *s != 0 => (1, *s),
            _ => (2, 0),
        };
        (self.at, class, sub, self.seq)
    }
}

thread_local! {
    /// This thread's rank on the clock that started it (`u64::MAX`: not started by one).
    pub(super) static RANK: Cell<u64> = const { Cell::new(u64::MAX) };
}

pub(super) struct Timeline {
    pub(super) now: Timestamp,
    pub(super) seq: u64,
    pub(super) timers: Vec<Timer>,
    /// Registered threads that are not parked on this clock.
    pub(super) running: usize,
    /// Threads started through `Spawn` so far (the next one's rank).
    pub(super) spawned: u64,
    pub(super) advancing: bool,
    /// How it runs beside the time of the run it is in.
    pub(super) pace: Pace,
    /// The latest instant of the run its machine was told of.
    pub(super) reached: RunTime,
    /// Since when its machine has no power, while it has none.
    pub(super) off: Option<RunTime>,
    pub(super) wall: Wall,
}

pub(super) struct Shared {
    pub(super) tl: Mutex<Timeline>,
    pub(super) cv: Condvar,
    /// The thread that made the clock: the test's, the only one that advances it outside a
    /// step of a scenario whose clock this is, and a `Sim`.
    pub(super) driver: ThreadId,
    /// A `Sim` drives this clock: a direct `advance` is refused (it would not run the
    /// sim's tasks).
    pub(super) owned: AtomicBool,
    /// The clock of a scenario whose world declares none: it reads 0 and never moves.
    pub(super) frozen: bool,
    /// Why no advance from outside reaches this clock, so a wait past its time by the thread
    /// that made it, the one thread that could advance it, never ends and panics with this;
    /// `None` for a clock the test drives.
    pub(super) unadvanced: Option<String>,
    /// Time is the machine's: each look at the timeline brings it there, and nothing moves it.
    pub(super) machine: bool,
    /// Its time is not the run's: what a conversion asks before it takes the lock.
    pub(super) paced: AtomicBool,
    /// The world's cards, whose due work an advance runs in time order with the timers.
    pub(super) cards: OnceLock<Weak<Cards>>,
}

thread_local! {
    /// The clocks this thread counts on: (clock, running).
    pub(super) static REG: RefCell<Registry> = const { RefCell::new(Registry(Vec::new())) };
    /// The scenario runner's hook for a sync step that waits on the clock.
    pub(super) static HOOK: RefCell<Option<(Weak<Shared>, Hook)>> = const { RefCell::new(None) };
    /// The scenario step being performed on this thread (0: none), and the address of its
    /// scenario's clock: a sleep registered on that clock inside the step, through any
    /// combinator, belongs to it, and the step may advance that clock.
    pub(super) static STEP: Cell<(u64, usize)> = const { Cell::new((0, 0)) };
}

/// A thread as a report names it: its name, else its start rank on the clock (`#1`, the
/// first thread started through `Spawn`), else its id. Stable from run to run for a
/// named or clock-started thread.
pub(super) fn thread_label(name: Option<&str>, rank: u64) -> String {
    match name {
        Some(n) => format!("`{n}`"),
        None if rank != u64::MAX => format!("#{rank} (started through the clock)"),
        None => format!("{:?}", thread::current().id()),
    }
}

pub(super) struct Registry(Vec<(Weak<Shared>, bool)>);
impl Drop for Registry {
    /// A thread that exits stops counting.
    fn drop(&mut self) {
        for (w, running) in self.0.drain(..) {
            if let Some(sh) = w.upgrade() {
                let mut tl = sh.tl.lock().unwrap_or_else(PoisonError::into_inner);
                if running {
                    tl.running -= 1;
                }
                drop(tl);
                sh.cv.notify_all();
            }
        }
    }
}

impl SimClock {
    pub(super) fn lock(&self) -> MutexGuard<'_, Timeline> {
        let mut tl = self.0.tl.lock().unwrap_or_else(PoisonError::into_inner);
        if self.0.machine {
            tl.now = tl.now.max(Timestamp::from_nanos(machine::now()));
        }
        tl
    }
    pub(super) fn wait<'g>(&self, g: MutexGuard<'g, Timeline>) -> MutexGuard<'g, Timeline> {
        self.0.cv.wait(g).unwrap_or_else(PoisonError::into_inner)
    }
    /// Waits until every counted thread but this one is parked on the clock or gone. A
    /// counted thread that blocks on something else (a channel, a mutex, a syscall) is
    /// running as far as the clock knows, and is waited for, however long that takes: the
    /// clock never judges a wait it cannot see (a hang there is ended by the test runner's
    /// timeout, `slow-timeout` in nextest).
    pub(super) fn settle<'g>(&self, mut tl: MutexGuard<'g, Timeline>) -> MutexGuard<'g, Timeline> {
        while self.others_running(&tl) > 0 {
            tl = self.wait(tl);
        }
        tl
    }
    /// Whether this thread counts on this clock, and whether it is running.
    pub(super) fn me(&self) -> Option<bool> {
        REG.with(|r| r.borrow().0.iter().find(|(w, _)| w.as_ptr() == Arc::as_ptr(&self.0)).map(|(_, run)| *run))
    }
    pub(super) fn set_me(&self, running: bool) {
        REG.with(|r| {
            let mut r = r.borrow_mut();
            match r.0.iter_mut().find(|(w, _)| w.as_ptr() == Arc::as_ptr(&self.0)) {
                Some(e) => e.1 = running,
                None => r.0.push((Arc::downgrade(&self.0), running)),
            }
        });
    }
    pub(super) fn forget_me(&self) {
        REG.with(|r| r.borrow_mut().0.retain(|(w, _)| w.as_ptr() != Arc::as_ptr(&self.0)));
    }
    /// Counted threads running, other than this one.
    pub(super) fn others_running(&self, tl: &Timeline) -> usize {
        tl.running - usize::from(self.me() == Some(true))
    }
    /// The token of the step being performed on this thread when its scenario's clock is
    /// this one (0: none).
    pub(super) fn step(&self) -> u64 {
        let (token, clock) = STEP.with(Cell::get);
        if clock == Arc::as_ptr(&self.0) as usize { token } else { 0 }
    }
}
