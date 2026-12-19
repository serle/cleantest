//! Bytes a card reaches: a piece of a pool's pages, or of memory the program mapped for it.

use cleantest_sim::device::{Agent, DeviceMemory, ProgramMemory};

/// Whose bytes they are.
#[derive(Clone, Debug)]
pub(crate) enum Bytes {
    /// The world's pages: a pool's, or another simulated library's.
    World(DeviceMemory),
    /// The program's own.
    Program(ProgramMemory),
}

impl Bytes {
    fn range(&self) -> (usize, usize) {
        match self {
            Self::World(m) => (m.address().addr().get(), m.len()),
            Self::Program(m) => (m.address().addr().get(), m.len()),
        }
    }
    /// `[at, at + len)`, where it is inside.
    pub(crate) fn place(&self, at: usize, len: usize) -> Option<Place> {
        let (start, whole) = self.range();
        let from = at.checked_sub(start)?;
        (from.checked_add(len)? <= whole).then(|| Place { bytes: self.clone(), from, len })
    }
}

/// A run of bytes a card reads or writes.
#[derive(Clone, Debug)]
pub(crate) struct Place {
    bytes: Bytes,
    from: usize,
    len: usize,
}

impl Place {
    /// Whether the mapping it is in still stands.
    pub(crate) fn is_live(&self) -> bool {
        match &self.bytes {
            Bytes::World(m) => !m.is_retired(),
            Bytes::Program(m) => !m.is_released(),
        }
    }
    /// Copies the bytes out, onto the end of `into`.
    pub(crate) fn read(&self, into: &mut Vec<u8>) {
        let had = into.len();
        into.resize(had + self.len, 0);
        match &self.bytes {
            Bytes::World(m) => m.by(Agent::Card).read_bytes(self.from, &mut into[had..]),
            Bytes::Program(m) => m.read_bytes(self.from, &mut into[had..]),
        }
    }
    /// Copies `bytes` in, `at` bytes from the start; what does not fit is left out.
    pub(crate) fn write(&self, at: usize, bytes: &[u8]) {
        let room = self.len.saturating_sub(at);
        let bytes = &bytes[..bytes.len().min(room)];
        match &self.bytes {
            Bytes::World(m) => m.by(Agent::Card).write_bytes(self.from + at, bytes),
            Bytes::Program(m) => m.write_bytes(self.from + at, bytes),
        }
    }
}
