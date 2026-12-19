//! A gate: where a thread of a scheduled run waits for its turn, and where the thread that
//! gives the turn up posts it.
//!
//! ```text
//!   Closed ──post──► Posted ──the waiter takes it──► Closed
//!     │                ▲
//!     │ the waiter     │ post: the one transition that wakes the kernel
//!     ▼ has looked     │
//!   Asleep ────────────┘
//! ```
//!
//! The waiter looks at the word a few times, then says it sleeps and sleeps in the
//! kernel on that value, so a post that lands between the two is seen by the kernel's own
//! compare; the poster wakes the kernel only when the waiter has said it sleeps. One thread
//! waits on a gate, and any thread posts it; a post is never lost, and two posts with no pass
//! between them are one.

use core::sync::atomic::Ordering;

use crate::sync::AtomicU32;

const CLOSED: u32 = 0;
const POSTED: u32 = 1;
const ASLEEP: u32 = 2;

/// How many looks the waiter takes before it sleeps: enough for a post that is already on its
/// way, and no more.
///
/// A longer look would save the kernel's switch, some 2 us, when the turn comes back at once on a
/// machine with cores to spare. But every waiting thread of the run would look, and beside other
/// work each of them takes a core from whoever has something to do: with 32 runs side by side on
/// 32 cores, 2,000 looks took ten times the processor time of these, and ten times as long.
#[cfg(not(loom))]
const LOOKS: u32 = 10;
#[cfg(loom)]
const LOOKS: u32 = 1;

/// One thread's gate.
#[derive(Debug)]
pub struct Gate {
    word: AtomicU32,
    /// The kernel's side of the sleep, as loom can model it: a compare and a sleep in one step.
    #[cfg(loom)]
    kernel: (loom::sync::Mutex<()>, loom::sync::Condvar),
}

impl Default for Gate {
    fn default() -> Self {
        Self::new()
    }
}

impl Gate {
    /// Returns a closed gate.
    #[must_use]
    pub fn new() -> Self {
        Self {
            word: AtomicU32::new(CLOSED),
            #[cfg(loom)]
            kernel: (loom::sync::Mutex::new(()), loom::sync::Condvar::new()),
        }
    }
    /// Posts the gate: its waiter passes, now or when it next waits.
    pub fn post(&self) {
        if self.word.swap(POSTED, Ordering::AcqRel) == ASLEEP {
            #[cfg(not(cleantest_mutant = "gate_no_wake"))]
            self.wake();
        }
    }
    /// Waits until the gate is posted, and closes it again.
    pub fn pass(&self) {
        for _ in 0..LOOKS {
            if self.take() {
                return;
            }
            core::hint::spin_loop();
        }
        loop {
            // Asleep already: a wake that was not this gate's post ended the last sleep.
            if matches!(self.word.compare_exchange(CLOSED, ASLEEP, Ordering::AcqRel, Ordering::Acquire), Ok(_) | Err(ASLEEP)) {
                self.sleep();
            }
            if self.take() {
                return;
            }
        }
    }
    /// Waits until the gate is posted or `limit` has passed. `true`: it was posted, and is closed
    /// again; `false`: it was not, and a later post is for the next wait.
    #[cfg(not(loom))]
    pub fn pass_within(&self, limit: core::time::Duration) -> bool {
        let until = std::time::Instant::now().checked_add(limit);
        for _ in 0..LOOKS {
            if self.take() {
                return true;
            }
            core::hint::spin_loop();
        }
        loop {
            let left = until.map(|u| u.saturating_duration_since(std::time::Instant::now()));
            if left.is_some_and(|l| l.is_zero()) {
                // Not asleep any more, unless a post came first: that one is taken.
                return match self.word.compare_exchange(ASLEEP, CLOSED, Ordering::AcqRel, Ordering::Acquire) {
                    Ok(_) | Err(CLOSED) => false,
                    Err(_) => self.take(),
                };
            }
            if matches!(self.word.compare_exchange(CLOSED, ASLEEP, Ordering::AcqRel, Ordering::Acquire), Ok(_) | Err(ASLEEP)) {
                // An early return (a signal, a spurious wake) is handled by this loop.
                drop(crate::kernel::futex_wait(&self.word, ASLEEP, left));
            }
            if self.take() {
                return true;
            }
        }
    }
    /// Closes a posted gate; `false` when it was not posted.
    fn take(&self) -> bool {
        self.word.compare_exchange(POSTED, CLOSED, Ordering::AcqRel, Ordering::Acquire).is_ok()
    }

    /// Sleeps while the word says the waiter sleeps.
    #[cfg(not(loom))]
    fn sleep(&self) {
        // An early return (a signal, a spurious wake) is handled by the caller's loop.
        drop(crate::kernel::futex_wait(&self.word, ASLEEP, None));
    }
    #[cfg(not(loom))]
    fn wake(&self) {
        crate::kernel::futex_wake(&self.word, 1);
    }
    #[cfg(loom)]
    fn sleep(&self) {
        let held = self.kernel.0.lock().expect("invariant: the model's lock is not poisoned");
        if self.word.load(Ordering::Acquire) == ASLEEP {
            drop(self.kernel.1.wait(held).expect("invariant: the model's lock is not poisoned"));
        }
    }
    #[cfg(loom)]
    fn wake(&self) {
        let _held = self.kernel.0.lock().expect("invariant: the model's lock is not poisoned");
        self.kernel.1.notify_all();
    }
}

#[cfg(all(test, not(loom)))]
mod tests {
    use core::time::Duration;
    use std::{sync::Arc, thread, time::Instant};

    use super::Gate;

    #[test]
    fn a_limited_wait_ends_at_its_limit_or_with_the_post_and_never_takes_one_twice() {
        let gate = Arc::new(Gate::default());
        let from = Instant::now();
        assert!(!gate.pass_within(Duration::from_millis(5)));
        assert!(from.elapsed() >= Duration::from_millis(5));
        gate.post();
        assert!(gate.pass_within(Duration::ZERO), "a post made before the wait is taken");
        assert!(!gate.pass_within(Duration::ZERO), "and taken once");

        // Posts that meet the limit: each is taken by the wait it met, or by the next.
        let posts = 2_000_u32;
        let theirs = Arc::clone(&gate);
        let (told, heard) = std::sync::mpsc::sync_channel(0);
        let poster = thread::spawn(move || {
            for n in 0..posts {
                heard.recv().expect("the waiter's word");
                if n % 2 == 0 {
                    thread::sleep(Duration::from_micros(50));
                }
                theirs.post();
            }
        });
        for _ in 0..posts {
            told.send(()).expect("the poster's ear");
            while !gate.pass_within(Duration::from_micros(50)) {}
        }
        poster.join().expect("posted");
        assert!(!gate.pass_within(Duration::ZERO), "no post is left over");
    }
}
