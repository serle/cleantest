//! The clock block: one time and one slot per participant in `<world>/clock`, so every process
//! of a world reads the conductor's time without a system call, and the conductor knows which
//! participants may still run.
//!
//! ```text
//!   Free ──reserve (CAS, gen+1)──► Running ──last parker's CAS (the word it read)──► Idle
//!    ▲                              ▲   │                                           │
//!    │ conductor, having seen Gone  │   │ reaper: the process died                  │
//!    └──────────────────────── Gone ◄───┴───────────────────────────────────────────┤
//!                                   └──────────── mark (any waker): wakes+1 ◄────────┘
//! ```
//!
//! A model checker tried every interleaving of three participants, one of them joining late and
//! any one dying at any step: time never moves while a participant can run, never passes a
//! deadline that is due, and a mark meant for a slot's last owner does nothing to its next.

mod word;

use core::{array, sync::atomic::Ordering};
#[cfg(not(loom))]
use std::{
    io,
    path::Path,
    string::{String, ToString},
};

#[cfg(not(loom))]
use thiserror::Error;

pub use self::word::{SlotState, SlotWord};
#[cfg(not(loom))]
use super::mapped::MappedBlock;
use super::sync::{AtomicU32, AtomicU64};
#[cfg(not(loom))]
use crate::kernel as raw;
use crate::{commit::CommitWord, seqlock::Copies};

/// The participants one world holds at once: the test process, its children and peers, and
/// their device engines.
pub const MAX_PARTICIPANTS: usize = 64;
/// The first word of every clock block.
#[cfg(not(loom))]
const MAGIC: u64 = u64::from_le_bytes(*b"ctCLOCK1");
/// The layout this code reads; a block of another is refused at map time.
#[cfg(not(loom))]
const LAYOUT_VERSION: u32 = 3;
/// [`MAX_PARTICIPANTS`] as the header stores it.
#[cfg(not(loom))]
#[expect(clippy::cast_possible_truncation, reason = "64 fits a u32")]
const CAPACITY_FIELD: u32 = MAX_PARTICIPANTS as u32;

/// The block as it sits in the file: a header line, then one line per slot.
#[repr(C, align(64))]
pub struct ClockBlock {
    magic: u64,
    layout_version: u32,
    capacity: u32,
    /// Futex word: bumped after a slot goes `Idle` or `Gone`, or answers a rescan.
    changes: AtomicU32,
    /// Futex word: set once, at the world's end.
    ended: AtomicU32,
    /// The conductor's current rescan round.
    rescan_round: AtomicU64,
    /// Odd while the conductor commits a step: a joiner waits for it to be even before it reads
    /// the time.
    commit: CommitWord,
    /// Simulated time in nanoseconds since the epoch, on a line of its own: written only by the
    /// conductor, read by every participant without a system call and without waiting.
    time: Time,
    slots: [Slot; MAX_PARTICIPANTS],
}

/// The block's time: the shared seqlock over one word, alone on its cache line so a reader's
/// loads share no line with the futex words the participants store.
#[repr(C, align(64))]
struct Time(Copies<1>);

/// The right to commit the block's time: made once, with the block, by the test process that
/// creates it ([`ClockBlock::create`]); a participant that joins gets none. A commit takes it by
/// `&mut`, so its holder commits one step at a time, and it keeps the last time it published, so
/// the published time never moves back.
#[cfg(not(loom))]
pub struct Conductor {
    published: u64,
    /// The address of the block this conductor commits: a mapping or a heap block, neither of
    /// which moves while it is shared.
    block: usize,
}

#[cfg(all(test, not(loom)))]
impl Conductor {
    /// The conductor of `block`, which a unit test made in ordinary memory at `now_ns`
    /// ([`ClockBlock::new`]) and gives no other conductor.
    pub fn of_heap_block(block: &ClockBlock, now_ns: u64) -> Self {
        Self {
            published: now_ns,
            block: core::ptr::from_ref(block).addr(),
        }
    }
}

/// One participant's line of the block.
#[repr(C, align(64))]
pub struct Slot {
    /// Generation | wake count | state ([`SlotWord`]).
    word: AtomicU64,
    /// The participant's earliest pending deadline; `u64::MAX` for none.
    deadline_ns: AtomicU64,
    /// The last rescan round this participant answered.
    rescan_ack: AtomicU64,
    /// The participant's pidfs inode: the same number in every pid namespace.
    pidfd_ino: AtomicU64,
    /// Futex word of the participant's clock thread.
    clock_word: AtomicU32,
    _pad: [u8; 28],
}

#[cfg(not(loom))]
const _: () = assert!(size_of::<Slot>() == 64 && size_of::<Time>() == 64 && size_of::<ClockBlock>() == 64 * (2 + MAX_PARTICIPANTS));

/// Why a participant could not map a world's clock block.
#[cfg(not(loom))]
#[derive(Debug, Error)]
pub enum ClockBlockError {
    /// The file could not be created, opened or mapped.
    #[error("the clock block {path}: {source}")]
    Io {
        /// The block's file.
        path: String,
        /// What the system call answered.
        source: io::Error,
    },
    /// The file holds a block another layout wrote.
    #[error("the clock block {path} has magic {magic:#x}, layout {layout}, {capacity} slots; this build reads layout {LAYOUT_VERSION}, {MAX_PARTICIPANTS} slots")]
    Layout {
        /// The block's file.
        path: String,
        /// The magic found.
        magic: u64,
        /// The layout version found.
        layout: u32,
        /// The slot count found.
        capacity: u32,
    },
}

impl Slot {
    fn new() -> Self {
        Self {
            word: AtomicU64::new(SlotWord::FREE.bits()),
            deadline_ns: AtomicU64::new(u64::MAX),
            rescan_ack: AtomicU64::new(0),
            pidfd_ino: AtomicU64::new(0),
            clock_word: AtomicU32::new(0),
            _pad: [0; 28],
        }
    }
    /// Returns the slot's word now.
    pub fn word(&self) -> SlotWord {
        SlotWord::from_bits(self.word.load(Ordering::Acquire))
    }
    /// The last parker's step: publishes `deadline_ns`, then sets the slot `Idle` if its word is
    /// still `read` (no wake, death or reuse landed since the check). `false` when the word moved.
    pub fn go_idle(&self, read: SlotWord, deadline_ns: u64) -> bool {
        self.deadline_ns.store(deadline_ns, Ordering::Release);
        self.word
            .compare_exchange(read.bits(), read.with_state(SlotState::Idle).bits(), Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
    }
    /// Marks the slot before a wake: wake count + 1, `Running`. `false` (nothing changed) when
    /// the slot is `Free` or `Gone`.
    pub fn mark(&self) -> bool {
        let mut w = self.word();
        loop {
            if matches!(w.state(), SlotState::Free | SlotState::Gone) {
                return false;
            }
            match self.word.compare_exchange_weak(w.bits(), w.marked().bits(), Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return true,
                Err(now) => w = SlotWord::from_bits(now),
            }
        }
    }
    /// The reaper's step for a dead occupant of generation `generation`: `Gone`, retrying over
    /// marks that land between its read and its CAS. `false` when the slot is already past
    /// that generation (or `Gone` at it).
    pub fn gone(&self, generation: u16) -> bool {
        let mut w = self.word();
        loop {
            if w.generation() != generation || w.state() == SlotState::Gone {
                return false;
            }
            match self.word.compare_exchange_weak(w.bits(), w.with_state(SlotState::Gone).bits(), Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return true,
                Err(now) => w = SlotWord::from_bits(now),
            }
        }
    }
    /// The conductor's step once it has seen `Gone`: the slot is `Free` for its next occupant.
    pub fn free(&self, gone: SlotWord) -> bool {
        gone.state() == SlotState::Gone
            && self
                .word
                .compare_exchange(gone.bits(), gone.with_state(SlotState::Free).bits(), Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
    }
    /// Records the participant's pidfs inode, for the journal and kept evidence.
    pub fn set_pidfd_ino(&self, ino: u64) {
        self.pidfd_ino.store(ino, Ordering::Release);
    }
}

impl ClockBlock {
    /// Returns a block at time `now_ns`, every slot `Free`.
    pub fn new(now_ns: u64) -> Self {
        Self {
            magic: 0,
            layout_version: 0,
            capacity: 0,
            changes: AtomicU32::new(0),
            ended: AtomicU32::new(0),
            rescan_round: AtomicU64::new(0),
            commit: CommitWord::new(),
            time: Time(Copies::new([now_ns])),
            slots: array::from_fn(|_| Slot::new()),
        }
    }
    /// Returns the simulated time, in nanoseconds since the epoch: the last time the conductor
    /// published whole, read without waiting for a commit in progress.
    #[cfg(not(loom))]
    pub fn now_ns(&self) -> u64 {
        let [t] = self.time.0.read();
        t
    }
    /// Publishes the step's time `t`, or the last time published if `t` is earlier: one commit.
    /// `false` when `conductor` is another block's, and nothing is stored.
    #[cfg(not(loom))]
    pub fn publish(&self, conductor: &mut Conductor, t: u64) -> bool {
        if conductor.block != core::ptr::from_ref(self).addr() {
            return false;
        }
        conductor.published = conductor.published.max(t);
        let published = conductor.published;
        // SAFETY: no other write of the time runs, in any process: a block has one conductor,
        // made with it (`create`, or a test's `of_heap_block`) and checked above to be this
        // block's, and this call holds it by `&mut`; a process that joins the block gets none.
        unsafe { self.time.0.write(|w| *w = [published]) };
        true
    }
    /// Commits a step to time `t` if every slot of `seen` still has the word the conductor's
    /// check read: the slot words are read again with readers held out, and the time is written
    /// only if none changed. `false` when one changed, or `conductor` is another block's;
    /// nothing is stored then, and the conductor looks again.
    #[cfg(not(loom))]
    pub fn commit(&self, conductor: &mut Conductor, seen: &[(usize, SlotWord)], t: u64) -> bool {
        if conductor.block != core::ptr::from_ref(self).addr() {
            return false;
        }
        let unchanged = || seen.iter().all(|&(i, word)| self.slot(i).is_some_and(|slot| slot.word() == word));
        self.commit.commit(unchanged, || {
            self.publish(conductor, t);
        })
    }
    /// Returns the time for a participant that has just changed its slot word (a join, a
    /// self-resume): it waits out a commit in progress, so the time it registers its deadlines
    /// against is not one a commit that missed it is about to replace.
    #[cfg(not(loom))]
    pub fn now_after_commit(&self) -> u64 {
        self.commit.pass();
        self.now_ns()
    }
    /// Whether the conductor is inside a commit.
    pub fn is_committing(&self) -> bool {
        self.commit.is_committing()
    }
    /// Leaves the time as a conductor killed in the middle of a commit leaves it.
    #[cfg(all(test, not(loom)))]
    pub fn abandon_a_commit(&self, junk: u64) {
        // SAFETY: the unit test that calls this is the block's only writer.
        unsafe { self.time.0.abandon_a_write(junk) };
    }
    /// Returns slot `i`, if the block has one.
    pub fn slot(&self, i: usize) -> Option<&Slot> {
        self.slots.get(i)
    }
    /// Reserves the first `Free` slot for a participant about to exist: its index and its word
    /// (`Running`, the next generation). `None` when every slot is taken or the world ended (a
    /// slot won after the end is given back).
    pub fn reserve(&self) -> Option<(usize, SlotWord)> {
        for (i, slot) in self.slots.iter().enumerate() {
            let w = slot.word();
            if w.state() != SlotState::Free {
                continue;
            }
            let won = w.reserved();
            if slot.word.compare_exchange(w.bits(), won.bits(), Ordering::AcqRel, Ordering::Acquire).is_err() {
                continue;
            }
            if self.is_ended() {
                slot.gone(won.generation());
                return None;
            }
            slot.deadline_ns.store(u64::MAX, Ordering::Release);
            return Some((i, won));
        }
        None
    }
    /// Returns whether the world has ended.
    pub fn is_ended(&self) -> bool {
        self.ended.load(Ordering::Acquire) != 0
    }
    /// The world's end: `ended` set, every `Free` slot sealed `Gone` so no join starts after it.
    pub fn end(&self) {
        self.ended.store(1, Ordering::Release);
        for slot in &self.slots {
            let w = slot.word();
            if w.state() == SlotState::Free {
                // A slot reserved between the read and the CAS sees `ended` and gives itself back.
                let _ = slot.word.compare_exchange(w.bits(), w.with_state(SlotState::Gone).bits(), Ordering::AcqRel, Ordering::Acquire);
            }
        }
        self.wake_changes();
        #[cfg(not(loom))]
        raw::futex_wake(&self.ended, u32::MAX);
    }
    /// Bumps `changes` and wakes the conductor: a slot went `Idle` or `Gone`, or answered a
    /// rescan.
    pub fn wake_changes(&self) {
        self.changes.fetch_add(1, Ordering::AcqRel);
        #[cfg(not(loom))]
        raw::futex_wake(&self.changes, u32::MAX);
    }
}

#[cfg(not(loom))]
impl ClockBlock {
    /// Creates `<world>/clock` at time `now_ns`, every slot `Free`, and returns it with the one
    /// [`Conductor`] that commits its time.
    ///
    /// # Errors
    ///
    /// [`ClockBlockError::Io`] when the file cannot be created or mapped.
    pub fn create(path: &Path, now_ns: u64) -> Result<(MappedBlock<Self>, Conductor), ClockBlockError> {
        let init = Self {
            magic: MAGIC,
            layout_version: LAYOUT_VERSION,
            capacity: CAPACITY_FIELD,
            ..Self::new(now_ns)
        };
        // SAFETY: `ClockBlock` is `#[repr(C)]` integers and atomics, valid for any bits, and after
        // creation its atomics are touched only through atomic operations (the header is written
        // here, before any other process exists, and only read after).
        let block = unsafe { MappedBlock::create(path, init) }.map_err(|source| ClockBlockError::Io {
            path: path.display().to_string(),
            source,
        })?;
        let conductor = Conductor {
            published: now_ns,
            block: core::ptr::from_ref::<Self>(&block).addr(),
        };
        Ok((block, conductor))
    }
    /// Maps an existing `<world>/clock`, checking its magic and layout.
    ///
    /// # Errors
    ///
    /// [`ClockBlockError::Io`] when it cannot be mapped; [`ClockBlockError::Layout`] when another
    /// layout wrote it.
    pub fn join(path: &Path) -> Result<MappedBlock<Self>, ClockBlockError> {
        // SAFETY: as in `create`; the header is checked below before anything else is read.
        let block = unsafe { MappedBlock::<Self>::join(path) }.map_err(|source| ClockBlockError::Io {
            path: path.display().to_string(),
            source,
        })?;
        if block.magic != MAGIC || block.layout_version != LAYOUT_VERSION || block.capacity != CAPACITY_FIELD {
            return Err(ClockBlockError::Layout {
                path: path.display().to_string(),
                magic: block.magic,
                layout: block.layout_version,
                capacity: block.capacity,
            });
        }
        Ok(block)
    }
}
