//! The futex waits in a machine's rings: a wait a ring holds is in the machine's list from its push,
//! so a wake made after the push ends it, whether a thread makes the wake (`os.futex_wake`) or a
//! ring does.
//!
//! The list is one machine model's: a wake by a forked child, whose model is its own, or by code that
//! calls the kernel itself, does not reach a ring here.

use std::{
    sync::{Mutex, MutexGuard, PoisonError},
    vec::Vec,
};

use super::{core::RingCore, op::Work};
use crate::sched::run;
use cleantest_process::kernel::{self as raw, FutexKey};

/// One wait a ring holds.
#[derive(Debug)]
struct Waiter {
    /// The ring's number on its machine, and the operation's in its ring.
    id: (u32, u64),
    word: FutexKey,
    woken: bool,
}

/// A machine's futex waits in rings, in the order they were pushed.
#[derive(Debug, Default)]
pub(crate) struct Waiters(Mutex<Vec<Waiter>>);

impl Waiters {
    fn list(&self) -> MutexGuard<'_, Vec<Waiter>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Forgets every wait.
    pub(super) fn clear(&self) {
        self.list().clear();
    }

    /// Wakes up to `n` of the waits on `word`, the oldest first; how many.
    pub(crate) fn wake(&self, word: FutexKey, n: u32) -> u32 {
        let mut woken = 0;
        for w in self.list().iter_mut().filter(|w| w.word == word && !w.woken).take(n as usize) {
            w.woken = true;
            woken += 1;
        }
        if woken > 0 {
            // A thread waiting in a ring's enter looks again.
            run::nudge();
        }
        woken
    }
}

impl RingCore {
    /// Calls `f` with the machine's list; `None` once the world is gone.
    fn waiters<T>(&self, f: impl FnOnce(&mut Vec<Waiter>) -> T) -> Option<T> {
        self.world.upgrade().map(|process| f(&mut process.machine.ring_model.futexes().list()))
    }

    /// Operation `seq` waits on the word at `word`.
    pub(crate) fn futex_waits(&self, seq: u64, word: usize) {
        let (id, word) = ((self.number, seq), FutexKey::of(word));
        self.waiters(|list| list.push(Waiter { id, word, woken: false }));
    }

    /// Whether the wait of operation `seq` was woken.
    pub(crate) fn futex_woken(&self, seq: u64) -> bool {
        self.waiters(|list| list.iter().any(|w| w.id == (self.number, seq) && w.woken)).unwrap_or(false)
    }

    /// Whether any wait of the ring's that the kernel has taken was woken and has not completed.
    /// One not taken yet is looked at when its instant comes.
    pub(crate) fn futex_is_woken(&self) -> bool {
        self.flight
            .iter()
            .any(|o| o.looked.is_some() && matches!(o.work, Work::FutexWait { changed: false, .. }) && self.futex_woken(o.seq))
    }

    /// Whether an operation in flight waits on a word.
    pub(crate) fn waits_on_a_futex(&self) -> bool {
        self.flight.iter().any(|o| matches!(o.work, Work::FutexWait { changed: false, .. }))
    }

    /// The wait of operation `seq` has completed.
    pub(crate) fn futex_ends(&self, seq: u64) {
        self.waiters(|list| list.retain(|w| w.id != (self.number, seq)));
    }

    /// Every wait of the ring's has ended, with the ring.
    pub(crate) fn futexes_end(&self) {
        self.waiters(|list| list.retain(|w| w.id.0 != self.number));
    }

    /// Wakes up to `n` waiters of the word at `word`: threads first, then rings; how many.
    pub(crate) fn futex_wake(&self, word: usize, n: u32) -> u32 {
        let key = FutexKey::of(word);
        let threads = run::with_core(|core, me| {
            let woken = core.futex_wake(key, n, u32::MAX);
            core.changed(Some(me), false);
            woken
        });
        let threads = threads.unwrap_or_else(|| raw::futex_wake_at(word, n, u32::MAX));
        let rings = self.world.upgrade().map_or(0, |process| process.machine.ring_model.futexes().wake(key, n.saturating_sub(threads)));
        threads + rings
    }
}
