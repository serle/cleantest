//! The commit word: the gate that holds a reader out of the conductor's commit of a step.
//!
//! ```text
//!   conductor                              a joiner (or a self-resume)
//!   ─────────                              ───────────────────────────
//!   saw every slot quiet                   changes its slot word (Free ─► Running)
//!   word += 1          (odd: committing)   waits while the word is odd
//!   re-reads the slot words                reads the time
//!     one changed ─► word += 1, no write
//!     none        ─► writes the time, word += 1 (even), wakes the waiters
//! ```
//!
//! Each side writes its own word and then reads the other's, so one of them sees the other: a
//! joiner whose slot the conductor did not see change waited for the even word, and reads the
//! time the commit wrote; a joiner that read the old time changed its slot before the
//! conductor's second look, and that commit wrote nothing. Both orders need the store and the
//! load not to pass each other, which is what the two fences are for.
//!
//! The word's waiters sleep on it; a conductor that dies inside a commit leaves it odd, and with
//! it the world has ended (the conductor is the test process).

use core::sync::atomic::Ordering;

use crate::sync::{AtomicU32, fence};

/// How many times a reader looks at an odd word before it sleeps: a commit is a few dozen
/// loads and one write.
#[cfg(not(loom))]
const LOOKS: u32 = 200;

/// The commit word of one clock block.
#[repr(transparent)]
pub struct CommitWord(AtomicU32);

impl CommitWord {
    /// Returns a word with no commit in progress.
    pub fn new() -> Self {
        Self(AtomicU32::new(0))
    }
    /// One commit, by the block's one conductor: holds readers out, asks `unchanged` whether
    /// what the conductor's check saw still stands, and calls `write` only if it does. Returns
    /// whether it wrote.
    pub fn commit(&self, unchanged: impl FnOnce() -> bool, write: impl FnOnce()) -> bool {
        self.0.fetch_add(1, Ordering::AcqRel);
        // The store above must not pass the loads `unchanged` makes: see the module's text.
        #[cfg(not(cleantest_mutant = "commit_no_fence"))]
        fence(Ordering::SeqCst);
        let stands = unchanged();
        if stands {
            write();
        }
        self.0.fetch_add(1, Ordering::AcqRel);
        #[cfg(not(loom))]
        crate::kernel::futex_wake(&self.0, u32::MAX);
        stands
    }
    /// A reader's pass: returns when no commit is in progress. The caller has already stored
    /// the change a commit must see (its slot word), and reads the time after this returns.
    pub fn pass(&self) {
        // The caller's store must not pass the load below.
        fence(Ordering::SeqCst);
        #[cfg(not(cleantest_mutant = "commit_no_wait"))]
        self.wait_even();
    }
    #[cfg(not(loom))]
    fn wait_even(&self) {
        let mut looks = 0;
        loop {
            let seen = self.0.load(Ordering::Acquire);
            if seen & 1 == 0 {
                return;
            }
            if looks < LOOKS {
                looks += 1;
                core::hint::spin_loop();
            } else {
                // Woken by the commit's end, or at once when the word has moved on; any other
                // return is looked at again above.
                let _ = crate::kernel::futex_wait(&self.0, seen, None);
            }
        }
    }
    #[cfg(loom)]
    fn wait_even(&self) {
        while self.0.load(Ordering::Acquire) & 1 == 1 {
            loom::thread::yield_now();
        }
    }
    /// Whether a commit is in progress.
    pub fn is_committing(&self) -> bool {
        self.0.load(Ordering::Acquire) & 1 == 1
    }
}

impl Default for CommitWord {
    fn default() -> Self {
        Self::new()
    }
}
