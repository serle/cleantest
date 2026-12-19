//! A link as it is declared ([`LinkSpec`]), and a line of it: what one end has on the wire, how
//! long it is busy, and what waits behind that.

use core::time::Duration;
use std::{collections::VecDeque, string::String, vec::Vec};

use worldports::Timestamp;

use crate::os::ring::Span;

/// The largest packet of a link that declares no `mtu:`.
pub(crate) const USUAL_MTU: u32 = 1500;

/// What happens to frames, as datagrams' senders and receivers see it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct FrameFaults {
    /// The part of them lost, of a million.
    pub(crate) loss: u32,
    /// The most later ones of its flow that overtake one.
    pub(crate) reorder: u8,
    /// The part of them that comes twice, of a million.
    pub(crate) duplicate: u32,
}

/// What a link does to what travels on it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct LinkRules {
    /// From a parcel's last byte leaving to its arrival; `None`, what its sending end has.
    pub(crate) latency: Option<Span>,
    /// Bits a second; `None`, the line is never busy.
    pub(crate) bandwidth: Option<u64>,
    /// The most bytes that wait for a line; `None`, no limit.
    pub(crate) queue: Option<u64>,
    /// A full queue makes the sender wait, and loses nothing.
    pub(crate) lossless: bool,
    pub(crate) mtu: u32,
    /// The part of all parcels lost, of a million.
    pub(crate) loss: u32,
    pub(crate) frames: FrameFaults,
    /// The part of the frames that arrive with a bit flipped which no checksum shows, of a
    /// million.
    pub(crate) slips_past: u32,
    /// From an end's wish to join a group to the switch's first parcel of it.
    pub(crate) join_delay: Span,
}

impl Default for LinkRules {
    fn default() -> Self {
        Self {
            latency: None,
            bandwidth: None,
            queue: None,
            lossless: false,
            mtu: USUAL_MTU,
            loss: 0,
            frames: FrameFaults::default(),
            slips_past: 0,
            join_delay: Span::exactly(Duration::ZERO),
        }
    }
}

impl LinkRules {
    /// Whether the rules hurt what travels here, so a link that carries nothing tests nothing.
    pub(crate) fn hurts(&self) -> bool {
        self.loss > 0 || self.frames != FrameFaults::default() || self.slips_past > 0
    }
}

/// One declared link.
#[derive(Clone, Debug)]
pub(crate) struct LinkSpec {
    /// Where it is declared, as a report names it: `world.links[0]`.
    pub(crate) key: String,
    /// The ends it joins, by their places among the machine's ends.
    pub(crate) ends: Vec<usize>,
    /// It sends by address and has a line to each end; a cable has one line each way.
    pub(crate) switch: bool,
    pub(crate) rules: LinkRules,
}

/// One direction of one end's wire.
#[derive(Debug, Default)]
pub(super) struct Line {
    free_at: Timestamp,
    /// What has not left: when it will have, and its bytes.
    waiting: VecDeque<(Timestamp, u64)>,
}

impl Line {
    /// When the line is free for what is sent at `now`.
    pub(super) fn free_at(&self, now: Timestamp) -> Timestamp {
        self.free_at.max(now)
    }

    /// Puts `bytes` on the line at `now`, and answers when the last of them has left; `None` when
    /// the queue before it is full.
    pub(super) fn take(&mut self, now: Timestamp, bytes: u32, rules: &LinkRules) -> Option<Timestamp> {
        let Some(rate) = rules.bandwidth else { return Some(now) };
        while self.waiting.front().is_some_and(|(leaves, _)| *leaves <= now) {
            self.waiting.pop_front();
        }
        let before: u64 = self.waiting.iter().map(|(_, n)| n).sum();
        let full = rules.queue.is_some_and(|most| before > 0 && before + u64::from(bytes) > most);
        if full && !rules.lossless {
            return None;
        }
        let nanos = u128::from(bytes) * 8 * 1_000_000_000 / u128::from(rate.max(1));
        let busy = Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX));
        let leaves = self.free_at(now).checked_add(busy).unwrap_or(Timestamp::MAX);
        self.free_at = leaves;
        self.waiting.push_back((leaves, bytes.into()));
        Some(leaves)
    }
}

#[cfg(test)]
mod tests {
    use super::{Line, LinkRules};
    use core::time::Duration;
    use worldports::Timestamp;

    #[test]
    fn a_line_is_busy_for_size_over_rate_and_a_full_queue_takes_nothing() {
        let rules = LinkRules {
            bandwidth: Some(8_000_000_000),
            queue: Some(2500),
            ..LinkRules::default()
        };
        let mut line = Line::default();
        let at = |n| Timestamp::ZERO + Duration::from_nanos(n);
        assert_eq!(line.take(at(0), 1000, &rules), Some(at(1000)), "a byte a nanosecond");
        assert_eq!(line.take(at(0), 1000, &rules), Some(at(2000)));
        assert_eq!(line.take(at(0), 1000, &rules), None);
        assert_eq!(line.take(at(1000), 1000, &rules), Some(at(3000)), "the first has left");
        let lossless = LinkRules { lossless: true, ..rules };
        assert_eq!(line.take(at(1000), 5000, &lossless), Some(at(8000)));
    }
}
