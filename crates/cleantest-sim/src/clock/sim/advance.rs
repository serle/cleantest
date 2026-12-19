//! How the runner and cleantest's executors step a `SimClock`: deadline by deadline, each run
//! to quiescence.

use std::{
    sync::{Arc, Weak, atomic::Ordering},
    thread,
};

use worldports::Timestamp;

use super::timeline::{HOOK, Hook, Kind};

use super::SimClock;
use crate::{device::Cards, sched::run};

impl SimClock {
    /// The timeline, held for a fork of the process by the calling thread.
    pub(crate) fn hold_for_fork(&self) -> impl Sized + '_ {
        self.lock()
    }
    /// Makes this the clock of a forked child, which has the forking thread alone: no other
    /// thread runs, waits or moves time here.
    pub(crate) fn fork_here(&self) {
        let mut tl = self.lock();
        tl.advancing = false;
        tl.running = usize::from(self.me() == Some(true));
        tl.timers.clear();
    }
    #[doc(hidden)]
    pub fn begin_advance(&self) {
        let mut tl = self.lock();
        assert!(!tl.advancing, "two advances of one SimClock at once: advance from one thread");
        tl.advancing = true;
    }
    #[doc(hidden)]
    pub fn end_advance(&self, t: Timestamp) {
        let mut tl = self.lock();
        if t > tl.now {
            tl.now = t;
        }
        tl.advancing = false;
        drop(tl);
        self.0.cv.notify_all();
    }
    /// Fires the earliest timer due by `limit`, moving `now` to its deadline, and, for a
    /// thread it wakes, wait until every counted thread is parked or gone. `false` when
    /// none is due. (What `advance` and cleantest's executors step with.)
    #[doc(hidden)]
    pub fn fire_next(&self, limit: Timestamp) -> bool {
        // Quiescent first: a running thread may be about to register a deadline.
        let mut tl = self.settle(self.lock());
        // The cards are asked with the clock let go: the two locks are never held together.
        if let Some(cards) = self.cards().filter(|c| !c.is_empty()) {
            let timer = tl.timers.iter().map(|t| t.at).min();
            drop(tl);
            if let Some(at) = cards.next_free().filter(|at| *at <= limit && timer.is_none_or(|t| *at <= t)) {
                let mut tl = self.lock();
                tl.now = tl.now.max(at);
                let now = tl.now;
                drop(tl);
                cards.run(now);
                return true;
            }
            tl = self.settle(self.lock());
        }
        let Some(i) = tl.timers.iter().enumerate().filter(|(_, t)| t.at <= limit).min_by_key(|(_, t)| t.key()).map(|(i, _)| i) else {
            return false;
        };
        let t = tl.timers.remove(i);
        if t.at > tl.now {
            tl.now = t.at;
        }
        t.fired.store(true, Ordering::Release);
        match t.kind {
            Kind::Task(w, _) => {
                drop(tl);
                if let Some(w) = w {
                    w.wake();
                }
            }
            Kind::Thread => {
                tl.running += 1;
                self.0.cv.notify_all();
                drop(self.settle(tl));
            }
            Kind::Hooked(_) => {}
        }
        true
    }
    /// Gives this timeline the world's cards, whose work [`fire_next`](Self::fire_next) runs.
    pub(crate) fn step_cards(&self, cards: &Arc<Cards>) {
        let _ = self.0.cards.set(Arc::downgrade(cards));
    }
    fn cards(&self) -> Option<Arc<Cards>> {
        self.0.cards.get().and_then(Weak::upgrade)
    }
    /// Whether the calling thread is the one that could move this clock.
    pub(crate) fn moved_only_here(&self) -> bool {
        thread::current().id() == self.0.driver && !self.0.frozen && !self.0.machine && !run::scheduled()
    }
    /// Waits until every counted thread but this one is parked on the clock or gone. `true`
    /// when one was running (so it may have woken something).
    #[doc(hidden)]
    pub fn quiesce(&self) -> bool {
        let tl = self.lock();
        if self.others_running(&tl) == 0 {
            return false;
        }
        drop(self.settle(tl));
        true
    }
    /// Returns whether a pending sleep was registered while scenario step `token` was polled
    /// (the step waits on this clock, through whatever combinator it awaits).
    #[doc(hidden)]
    #[must_use]
    pub fn waits_on(&self, token: u64) -> bool {
        token != 0 && self.lock().timers.iter().any(|t| matches!(&t.kind, Kind::Task(_, s) if *s == token))
    }
    /// Sets or clears this thread's hook: while one is set, a `sleep_by` here calls it
    /// instead of parking.
    ///
    /// The scenario runner drives its script from inside a sync step that waits on the clock.
    /// The hook returns when the flag it is given is set (its deadline fired).
    #[doc(hidden)]
    pub fn set_hook(&self, hook: Option<Hook>) {
        HOOK.with(|h| *h.borrow_mut() = hook.map(|f| (Arc::downgrade(&self.0), f)));
    }
}
