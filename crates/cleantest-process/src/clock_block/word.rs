//! A slot word: generation (16 bits) | wake count (44 bits) | state (4 bits), one `u64` so one
//! compare-and-swap checks all three.

use core::fmt;

/// What the conductor may assume about a participant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SlotState {
    /// Nobody holds the slot; a joiner may reserve it.
    Free,
    /// The participant may run: the conductor waits for it.
    Running,
    /// Every thread of the participant is parked; its deadline is published.
    Idle,
    /// The participant is dead (or the world ended): free again once the conductor sees it.
    Gone,
}

/// The bits a wake count takes.
const WAKE_BITS: u32 = 44;
/// The bits a state takes.
const STATE_BITS: u32 = 4;
/// The wake count's bits, at the bottom of a `u64`.
const WAKE_MASK: u64 = (1 << WAKE_BITS) - 1;

/// A slot word, as read from or written to `Slot::word`.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct SlotWord(u64);

impl SlotWord {
    /// The word of a slot no participant has held: generation 0, no wakes, `Free`.
    pub const FREE: Self = Self(0);

    /// Returns the word for `generation`, `wakes` (its low 44 bits) and `state`.
    pub fn new(generation: u16, wakes: u64, state: SlotState) -> Self {
        let s = match state {
            SlotState::Free => 0,
            SlotState::Running => 1,
            SlotState::Idle => 2,
            SlotState::Gone => 3,
        };
        Self((u64::from(generation) << (WAKE_BITS + STATE_BITS)) | ((wakes & WAKE_MASK) << STATE_BITS) | s)
    }
    /// Returns the word as stored.
    pub const fn bits(self) -> u64 {
        self.0
    }
    /// Returns the word stored as `bits`.
    pub const fn from_bits(bits: u64) -> Self {
        Self(bits)
    }
    /// Returns the slot's generation: bumped by each reservation, so a dead occupant's late CAS
    /// fails.
    pub const fn generation(self) -> u16 {
        let [hi, lo, ..] = self.0.to_be_bytes();
        u16::from_be_bytes([hi, lo])
    }
    /// Returns the wake count: bumped by each mark, so a go-`Idle` CAS that raced a wake fails.
    pub const fn wakes(self) -> u64 {
        (self.0 >> STATE_BITS) & WAKE_MASK
    }
    /// Returns the slot's state; a state value no writer stores reads as `Gone`, so a stray
    /// word is never taken for a live participant.
    pub const fn state(self) -> SlotState {
        match self.0 & ((1 << STATE_BITS) - 1) {
            0 => SlotState::Free,
            1 => SlotState::Running,
            2 => SlotState::Idle,
            _ => SlotState::Gone,
        }
    }
    /// Returns this word with `state`, generation and wake count kept.
    pub fn with_state(self, state: SlotState) -> Self {
        Self::new(self.generation(), self.wakes(), state)
    }
    /// Returns the word a reservation writes over this `Free` one: the next generation,
    /// `Running`.
    pub fn reserved(self) -> Self {
        Self::new(self.generation().wrapping_add(1), 0, SlotState::Running)
    }
    /// Returns the word a mark writes: one more wake, `Running`.
    pub fn marked(self) -> Self {
        Self::new(self.generation(), self.wakes().wrapping_add(1), SlotState::Running)
    }
}

impl fmt::Debug for SlotWord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "(gen {}, wakes {}, {:?})", self.generation(), self.wakes(), self.state())
    }
}
