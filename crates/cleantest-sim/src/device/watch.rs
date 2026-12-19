//! A word that a card's work waits for, and what the word must hold.

use core::fmt;

use super::{DeviceMemory, Fence, ProgramMemory};

/// What a watched word must hold for its work to run.
///
/// ```
/// use cleantest_sim::device::Want;
///
/// assert!(Want::AtLeast(3).holds(5));
/// assert!(!Want::Equal(3).holds(5));
/// assert!(Want::AnyBit(0b110).holds(0b010));
/// ```
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum Want {
    /// Exactly this value.
    Equal(u64),
    /// This value or more.
    AtLeast(u64),
    /// Any bit of this mask set.
    AnyBit(u64),
}

impl Want {
    /// Returns whether a word that reads `value` is what is wanted.
    #[must_use]
    pub const fn holds(self, value: u64) -> bool {
        match self {
            Self::Equal(v) => value == v,
            Self::AtLeast(v) => value >= v,
            Self::AnyBit(mask) => value & mask != 0,
        }
    }
}

pub(super) enum Word {
    Memory {
        memory: DeviceMemory,
        offset: usize,
        wide: bool,
    },
    Program {
        memory: ProgramMemory,
        offset: usize,
        wide: bool,
    },
    /// 1 once the fence has signalled.
    Fence(Fence),
}

/// A word and what it must hold, for [`Outbox::when`](super::Outbox::when).
///
/// A word of device memory is watched with [`DeviceMemory::watch_u32`]; a word of the program's
/// own, which a library was handed a pointer to, with [`ProgramMemory::watch_u32`]. Every look
/// at either is made under the world's memory lock, as every access of a card is.
pub struct Watch {
    word: Word,
    want: Want,
}

impl fmt::Debug for Watch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.word {
            Word::Memory { memory, offset, .. } => write!(f, "Watch({:?} of `{}` at {offset})", self.want, memory.name()),
            Word::Program { memory, offset, .. } => write!(f, "Watch({:?} of `{}` at {offset})", self.want, memory.name()),
            Word::Fence(fence) => write!(f, "Watch({fence:?})"),
        }
    }
}

/// How a watch stands when it is looked at.
pub(crate) enum Stands {
    Holds,
    Waits,
    /// Its memory is retired: the name of the memory.
    Retired(std::string::String),
}

impl Watch {
    pub(super) const fn over(word: Word, want: Want) -> Self {
        Self { word, want }
    }

    pub(crate) fn stands(&self) -> Stands {
        let value = match &self.word {
            Word::Memory { memory, .. } if memory.is_retired() => return Stands::Retired(memory.name().into()),
            Word::Memory { memory, offset, wide: true } => memory.read_u64(*offset),
            Word::Memory { memory, offset, .. } => u64::from(memory.read_u32(*offset)),
            Word::Program { memory, .. } if memory.is_released() => return Stands::Retired(memory.name().into()),
            Word::Program { memory, offset, wide: true } => memory.read_u64(*offset),
            Word::Program { memory, offset, .. } => u64::from(memory.read_u32(*offset)),
            Word::Fence(fence) => u64::from(fence.is_signalled()),
        };
        if self.want.holds(value) { Stands::Holds } else { Stands::Waits }
    }
}

impl DeviceMemory {
    /// Returns a watch on the 32-bit word at `offset`. It holds a handle, so the word stays
    /// readable; a watch on memory that is retired ends, as a failure of the test.
    ///
    /// # Panics
    ///
    /// When the word runs past the end or is misaligned.
    #[must_use]
    #[track_caller]
    pub fn watch_u32(&self, offset: usize, want: Want) -> Watch {
        let _ = self.read_u32(offset);
        Watch {
            word: Word::Memory {
                memory: self.clone(),
                offset,
                wide: false,
            },
            want,
        }
    }

    /// Returns a watch on the 64-bit word at `offset`, as [`DeviceMemory::watch_u32`].
    ///
    /// # Panics
    ///
    /// When the word runs past the end or is misaligned.
    #[must_use]
    #[track_caller]
    pub fn watch_u64(&self, offset: usize, want: Want) -> Watch {
        let _ = self.read_u64(offset);
        Watch {
            word: Word::Memory {
                memory: self.clone(),
                offset,
                wide: true,
            },
            want,
        }
    }
}

impl ProgramMemory {
    /// Returns a watch on the 32-bit word at `offset`; a watch on memory the library has let go
    /// of ends, as a failure of the test.
    ///
    /// # Panics
    ///
    /// When the word runs past the end or is misaligned.
    #[must_use]
    #[track_caller]
    pub fn watch_u32(&self, offset: usize, want: Want) -> Watch {
        let _ = self.read_u32(offset);
        let memory = self.clone();
        Watch::over(Word::Program { memory, offset, wide: false }, want)
    }

    /// Returns a watch on the 64-bit word at `offset`, as [`ProgramMemory::watch_u32`].
    ///
    /// # Panics
    ///
    /// When the word runs past the end or is misaligned.
    #[must_use]
    #[track_caller]
    pub fn watch_u64(&self, offset: usize, want: Want) -> Watch {
        let _ = self.read_u64(offset);
        let memory = self.clone();
        Watch::over(Word::Program { memory, offset, wide: true }, want)
    }
}
