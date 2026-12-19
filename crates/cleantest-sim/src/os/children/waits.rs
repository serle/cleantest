//! The wait table's shared part: per slot, its arm word and the park records of its threads
//! parked at a point. A record's fields are written only by its owner; its word moves only by one
//! CAS or one store from whichever party moves it, so no lock spans processes.
//!
//! ```text
//!  record word:  EMPTY ──owner publishes──► PARKED ──release claims (CAS)──► CLAIMED
//!                  ▲                                                          │ mark the slot
//!                  └────── owner resumes ◄──────── MARKED ◄──── store, futex wake
//!  arm word:     point index (32) | nth (16) | epoch (16); epoch 0 means nothing is armed
//! ```
//!
//! A model checker tried threads that park while the test releases, re-arms or kills: no two
//! threads share a record, a release frees every thread parked when it began and none that parked
//! since, and no arrival is counted toward an older or half-written arming.

use core::{array, sync::atomic::Ordering};

use cleantest_process::{
    clock_block::MAX_PARTICIPANTS,
    sync::{AtomicU32, AtomicU64},
};

/// The park records each slot has: at most this many of a participant's threads park at once.
pub(crate) const RECORDS: usize = 16;

/// A record's word: nobody parked here.
pub(crate) const EMPTY: u32 = 0;
/// A thread is parked here, waiting.
pub(crate) const PARKED: u32 = 1;
/// A release claimed the record: its slot is being marked.
pub(crate) const CLAIMED: u32 = 2;
/// The slot is marked: the thread may run.
pub(crate) const MARKED: u32 = 3;

/// One thread's park record.
#[repr(C, align(16))]
pub(crate) struct ParkRecord {
    /// Futex word: `EMPTY`, `PARKED`, `CLAIMED` or `MARKED`.
    pub(crate) word: AtomicU32,
    /// The point it parked at (its index), written by its owner before `PARKED`.
    pub(crate) point: AtomicU32,
    /// The arming it parked for (0: a declared park).
    pub(crate) epoch: AtomicU32,
    _pad: u32,
}

/// One slot's part of the table.
#[repr(C, align(64))]
pub(crate) struct SlotWaits {
    /// The test's arming of the participant, read by it at each arrival.
    pub(crate) arm: AtomicU64,
    pub(crate) records: [ParkRecord; RECORDS],
}

/// The table, one part per clock-block slot.
#[repr(C, align(64))]
pub(crate) struct WaitTable {
    slots: [SlotWaits; MAX_PARTICIPANTS],
}

/// An arming as the arm word holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Arming {
    /// The point's index ([`point_index`](crate::points::point_index)).
    pub(crate) point: u32,
    /// Which arrival from the arming parks (from 1).
    pub(crate) nth: u16,
    /// The arming's number for its participant, from 1; 0 is never stored by an arming.
    pub(crate) epoch: u16,
}

impl Arming {
    /// Returns the arm word.
    pub(crate) fn word(self) -> u64 {
        (u64::from(self.point) << 32) | (u64::from(self.nth) << 16) | u64::from(self.epoch)
    }
    /// Returns the arming a word holds; `None` for 0 (nothing armed).
    pub(crate) fn from_word(w: u64) -> Option<Self> {
        let [p0, p1, p2, p3, n0, n1, e0, e1] = w.to_be_bytes();
        let epoch = u16::from_be_bytes([e0, e1]);
        (epoch != 0).then(|| Self {
            point: u32::from_be_bytes([p0, p1, p2, p3]),
            nth: u16::from_be_bytes([n0, n1]),
            epoch,
        })
    }
}

impl ParkRecord {
    fn new() -> Self {
        Self {
            word: AtomicU32::new(EMPTY),
            point: AtomicU32::new(0),
            epoch: AtomicU32::new(0),
            _pad: 0,
        }
    }
}

impl SlotWaits {
    fn new() -> Self {
        Self {
            arm: AtomicU64::new(0),
            records: array::from_fn(|_| ParkRecord::new()),
        }
    }
    /// Claims every parked record (one CAS each), returning which: the first pass of a release,
    /// so a park published after it is not released by it.
    pub(crate) fn claim_parked(&self) -> [bool; RECORDS] {
        array::from_fn(|i| self.records[i].word.compare_exchange(PARKED, CLAIMED, Ordering::AcqRel, Ordering::Acquire).is_ok())
    }
    /// Returns whether a wake is on its way to a record (claimed or marked, not yet resumed):
    /// the last parker's check before it goes `Idle`.
    pub(crate) fn wake_in_flight(&self) -> bool {
        self.records.iter().any(|r| matches!(r.word.load(Ordering::Acquire), CLAIMED | MARKED))
    }
}

impl WaitTable {
    /// Returns a table with nothing armed and nothing parked.
    pub(crate) fn new() -> Self {
        Self {
            slots: array::from_fn(|_| SlotWaits::new()),
        }
    }
    /// Returns slot `i`'s part, if the table has one.
    pub(crate) fn slot(&self, i: usize) -> Option<&SlotWaits> {
        self.slots.get(i)
    }
}
