//! The program's bytes as a command names them: [`Buffer`].

use core::ops::Range;

use cleantest_sim::device::DeviceMemory;
use cleantest_sim_dpdk::eal::Reached;

/// A run of bytes a drive reaches by itself.
#[derive(Clone, Debug)]
pub(crate) enum Piece {
    /// Of memory the env layer gave out.
    Own(DeviceMemory, Range<usize>),
    /// Of the program's own, mapped for devices.
    Mapped(Reached, usize),
    /// Of the program's own, known to the driver and mapped for no device.
    Nowhere(usize),
}

impl Piece {
    fn len(&self) -> usize {
        match self {
            Self::Own(_, range) => range.len(),
            Self::Mapped(_, len) | Self::Nowhere(len) => *len,
        }
    }
    /// Where no mapping is, or is no more, the drive reads all ones, and what it writes is lost:
    /// the IOMMU stops both, and the command still ends well.
    fn read(&self, into: &mut Vec<u8>) {
        let from = into.len();
        match self {
            Self::Mapped(reached, _) if reached.is_mapped() => reached.read(into),
            Self::Mapped(_, len) | Self::Nowhere(len) => into.resize(from + len, 0xff),
            Self::Own(memory, range) => {
                into.resize(from + range.len(), 0);
                memory.read_bytes(range.start, &mut into[from..]);
            }
        }
    }
    fn write(&self, bytes: &[u8]) {
        match self {
            Self::Mapped(reached, _) if reached.is_mapped() => reached.write(0, bytes),
            Self::Mapped(..) | Self::Nowhere(_) => {}
            Self::Own(memory, range) => memory.write_bytes(range.start, bytes),
        }
    }
}

/// Where a command's bytes are.
#[derive(Clone, Debug)]
pub(crate) enum Buffer {
    /// In the program's memory, which the drive on the bus reads and writes by itself.
    Reached(Vec<Piece>),
    /// On the wire: what a write sent, and nothing for a read, whose bytes come with the answer.
    Sent(Vec<u8>),
}

impl Buffer {
    /// Nothing at all: a flush's.
    pub(crate) const NONE: Self = Self::Sent(Vec::new());

    pub(crate) fn read(&self) -> Vec<u8> {
        match self {
            Self::Sent(bytes) => bytes.clone(),
            Self::Reached(pieces) => {
                let mut bytes = Vec::new();
                pieces.iter().for_each(|p| p.read(&mut bytes));
                bytes
            }
        }
    }
    /// Puts what a read found where it goes, and answers what is left for the wire.
    pub(crate) fn fill(&self, bytes: Vec<u8>) -> Vec<u8> {
        let Self::Reached(pieces) = self else { return bytes };
        let mut rest = bytes.as_slice();
        for piece in pieces {
            let (here, after) = rest.split_at(piece.len().min(rest.len()));
            piece.write(here);
            rest = after;
        }
        Vec::new()
    }
}
