//! Where a completion came from: the device's own word, or an end the library
//! made up. Each completion a fake hands back is journaled with its origin, and a range handed
//! back on a synthesized end is watched: a device write into it afterwards is journaled too,
//! for a scenario to assert on.
//!
//! ```text
//!  completed(&ring, 0..64, Origin::Synthesized)   device completion `ring` [0, 64) synthesized
//!  ring.by(Agent::Card).write_bytes(8, ..)        device late_write `ring` [8, 16) after a synthesized end
//! ```

use core::{fmt, ops::Range};
use std::{
    format,
    string::String,
    sync::{MutexGuard, PoisonError},
    vec::Vec,
};

use super::{Agent, DeviceMemory, Memories};

/// Who ended a piece of device work.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum Origin {
    /// The device wrote the completion: its end is confirmed.
    Device,
    /// The device flushed the work (a queue in error): it did not run, though a READ's bytes may
    /// still have landed.
    Flushed,
    /// The device acknowledged a destroy of its queue.
    DestroyAcked,
    /// The library made the end up in software (a failed device, a freed queue): nothing says
    /// the device is done with the range.
    Synthesized,
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Device => "device",
            Self::Flushed => "flushed",
            Self::DestroyAcked => "destroy_acked",
            Self::Synthesized => "synthesized",
        })
    }
}

/// A range handed back on a synthesized end: region number, region range, and its name.
pub(crate) type Abandoned = (u64, Range<usize>, String);

impl Memories {
    /// Journals a completion of `range` of `memory` with its origin; a synthesized one is
    /// watched for a late device write.
    pub(crate) fn completed(&self, memory: &DeviceMemory, range: Range<usize>, origin: Origin) {
        let (start, end) = memory.region_range(&range);
        self.journal
            .record_text("device", "completion", format!("`{}` [{}, {}) {origin}", memory.name(), range.start, range.end));
        if origin == Origin::Synthesized {
            let mut a = self.abandoned();
            a.push((memory.region.number(), start..end, String::from(memory.name())));
        }
    }

    /// A write by `writer` to `range` of region `region`: journaled when it lands in a range
    /// handed back on a synthesized end.
    pub(crate) fn after_write(&self, writer: Agent, region: u64, range: &Range<usize>) {
        if writer == Agent::Host {
            return;
        }
        let hits: Vec<String> = self
            .abandoned()
            .iter()
            .filter(|(r, a, _)| *r == region && a.start < range.end && range.start < a.end)
            .map(|(_, a, name)| format!("`{name}` [{}, {}) by {writer:?} after a synthesized end", range.start.max(a.start), range.end.min(a.end)))
            .collect();
        for h in hits {
            self.journal.record_text("device", "late_write", h);
        }
    }

    fn abandoned(&self) -> MutexGuard<'_, Vec<Abandoned>> {
        self.abandoned.lock().unwrap_or_else(PoisonError::into_inner)
    }
}
