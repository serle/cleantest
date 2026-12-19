//! The one seqlock of shared memory: two copies of `N` words, each under a sequence of its own
//! (odd while a writer rewrites it), and one index word naming the whole one. A reader never
//! waits on a writer: a copy being rewritten sends it to the other, so a writer stopped or killed
//! at any step holds no reader up.
//!
//! ```text
//!   active ─► copy[0]: seq  words…      a write: the copy `active` does not name goes odd,
//!             copy[1]: seq  words…      takes the changed words, goes even, then `active`
//!                                       names it
//!   a read:  active; that copy's seq (odd: again); the words; fence; seq again (moved: again);
//!            active again (moved: again), so a copy written and not yet published is not kept
//! ```
//!
//! Its users: the host block's machine words (`N` = 32, writers take turns under the block's
//! robust mutex), and the clock block's time (`N` = 1, written only by the block's one
//! conductor).
//!
//! A model checker tried every interleaving of writers and a reader: a copy kept is one write's
//! whole image, a second read never keeps an earlier write than the first, and every read ends
//! whatever the writers do.

use core::{array, hint, sync::atomic::Ordering};

use crate::sync::{AtomicU64, fence};

/// One copy: its sequence (odd while a writer rewrites it) and its words.
#[repr(C)]
pub struct Copy<const N: usize> {
    seq: AtomicU64,
    words: [AtomicU64; N],
}

/// The two copies and the index of the whole one, as they sit in a shared block.
#[repr(C)]
pub struct Copies<const N: usize> {
    /// The copy a reader reads (its low bit: any other bits a dead writer left are ignored).
    active: AtomicU64,
    copy: [Copy<N>; 2],
}

impl<const N: usize> Copy<N> {
    fn new(words: [u64; N]) -> Self {
        Self {
            seq: AtomicU64::new(0),
            words: words.map(AtomicU64::new),
        }
    }
}

impl<const N: usize> Copies<N> {
    /// Returns copies holding `words`, copy 0 active.
    pub fn new(words: [u64; N]) -> Self {
        Self {
            active: AtomicU64::new(0),
            copy: [Copy::new(words), Copy::new(words)],
        }
    }
    /// Reads the active copy once: its words when the copy was whole for the whole read and is
    /// still the one `active` names, `None` when a writer was rewriting it or has not published
    /// it yet (read again: `active` then names the whole, published copy).
    pub fn try_read(&self) -> Option<[u64; N]> {
        let chosen = index(self.active.load(Ordering::Acquire));
        let copy = &self.copy[chosen];
        let before = copy.seq.load(Ordering::Acquire);
        if before % 2 == 1 {
            return None;
        }
        let words = array::from_fn(|i| copy.words[i].load(Ordering::Relaxed));
        // Orders the word loads before the re-read: without it a weakly ordered CPU may satisfy
        // a word load after the re-read, and a word a later writer stored would pass validation.
        #[cfg(not(cleantest_mutant = "seqlock_reader_fence"))]
        fence(Ordering::Acquire);
        if copy.seq.load(Ordering::Relaxed) != before {
            return None;
        }
        // The second look at `active`. A reader that chose its copy two writes ago can find it
        // whole and even while its writer has not yet published it: kept, that copy would be
        // newer than the one the reader's next read is sent to, and a value read once would then
        // go back (the clock's time), or be one a writer killed before its last store never
        // published.
        #[cfg(not(cleantest_mutant = "seqlock_active_again"))]
        if index(self.active.load(Ordering::Acquire)) != chosen {
            return None;
        }
        Some(words)
    }
    /// Reads the active copy whole, retrying while a writer rewrites the one it chose.
    #[cfg_attr(loom, expect(dead_code, reason = "the loom models read through `try_read`, which this loops over"))]
    pub fn read(&self) -> [u64; N] {
        loop {
            if let Some(words) = self.try_read() {
                return words;
            }
            hint::spin_loop();
        }
    }
    /// Writes the copy `active` does not name: its sequence to the next odd value, the active
    /// copy's words changed by `change`, its sequence even, then `active` names it.
    ///
    /// The next odd value, not `seq + 1`: a writer killed between its two sequence stores left
    /// the copy odd, and `seq + 2` keeps the sequence growing, so no reader sees one value before
    /// and after a rewrite.
    ///
    /// # Safety
    ///
    /// No other write of these copies runs at the same time, in any process: the caller holds
    /// the block's writer lock, or is the block's one writer. (Two writers on one inactive copy
    /// would publish a mix.)
    pub unsafe fn write(&self, change: impl FnOnce(&mut [u64; N])) {
        let from = index(self.active.load(Ordering::Relaxed));
        let to = 1 - from;
        let copy = &self.copy[to];
        let seq = copy.seq.load(Ordering::Relaxed);
        let odd = if seq % 2 == 1 { seq + 2 } else { seq + 1 };
        copy.seq.store(odd, Ordering::Relaxed);
        // Keeps every word store below from becoming visible before the odd sequence that
        // announces the rewrite.
        #[cfg(not(cleantest_mutant = "seqlock_writer_fence"))]
        fence(Ordering::Release);
        let mut words = array::from_fn(|i| self.copy[from].words[i].load(Ordering::Relaxed));
        change(&mut words);
        for (slot, w) in copy.words.iter().zip(words) {
            slot.store(w, Ordering::Relaxed);
        }
        copy.seq.store(odd + 1, Ordering::Release);
        self.active.store(u64::from(to == 1), Ordering::Release);
    }
}

#[cfg(all(test, not(loom)))]
impl<const N: usize> Copies<N> {
    /// Leaves the inactive copy as a writer killed between its two sequence stores leaves it:
    /// odd, its words half-written with `junk`, `active` unmoved.
    ///
    /// # Safety
    ///
    /// As [`Copies::write`].
    pub unsafe fn abandon_a_write(&self, junk: u64) {
        let copy = &self.copy[1 - index(self.active.load(Ordering::Relaxed))];
        let seq = copy.seq.load(Ordering::Relaxed);
        copy.seq.store(if seq % 2 == 1 { seq + 2 } else { seq + 1 }, Ordering::Relaxed);
        if let Some(w) = copy.words.first() {
            w.store(junk, Ordering::Relaxed);
        }
    }
}

/// The copy an index word names: its low bit, so any value a dead writer or a stray store left
/// stays in bounds.
fn index(active: u64) -> usize {
    usize::from(active % 2 == 1)
}
