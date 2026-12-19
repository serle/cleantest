//! What two pairs say to each other over a link, in trains.
//!
//! ```text
//!  asks                                              serves
//!  request #7 ──── Train, offset 0 ─────────────▶    lands, line by line
//!             ──── Train, offset 12K, the last ─▶    lands
//!             ◀─── Told: done through #7 ───────     once its last byte is there
//! ```
//!
//! A train is some packets of one pair sent back to back, which a link loses or delays whole. Each
//! says where in its request it belongs, so memory may hold the end of a write without its start,
//! and a cut leaves one half landed.

use core::time::Duration;

use cleantest_sim::{
    device::{Outbox, Window},
    fabric::{LinkAddress, Parcel, Route, Size},
};
use devlib_ibverbs::abi::{ibv_mtu, ibv_wc_status as Status};
use worldports::Timestamp;

use super::{RdmaNic, driven::Piece, pairs::Verb};

/// The protocol's name on a link.
pub(super) const ROCE: &str = "roce";
/// The bytes of a packet beside its data, as a link's MTU counts them: IP, UDP, the transport's
/// headers and its checksum.
const HEADERS: u32 = 60;
/// What a packet takes on the wire beside those: the Ethernet header, the preamble, the checksum
/// and the gap.
const AROUND: u32 = 38;
/// The most bytes of one train.
const TRAIN: u32 = 16 << 10;
/// The bytes a card writes into memory in one go.
const LINE: u64 = 64;

/// A place in a pair's stream: a request, by its number, and a byte of it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Place {
    pub(super) seq: u64,
    pub(super) offset: u64,
}

/// The two pairs of a connection, as a message names them.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Between {
    /// The pair that says it.
    pub(super) from: u32,
    /// The pair it is for.
    pub(super) to: u32,
    /// The number the requests' stream started at, on which the two must agree.
    pub(super) psn: u32,
}

/// Some packets of a request.
#[derive(Debug)]
pub(super) struct Train {
    pub(super) between: Between,
    /// Where its first byte belongs. Of a read, the first byte asked for.
    pub(super) at: Place,
    /// How long the request is, or what it reads.
    pub(super) whole: u64,
    pub(super) verb: Verb,
    pub(super) solicited: bool,
    pub(super) bytes: Vec<u8>,
}

/// What the peer says of the requests. Whatever it says of one, those before it are done.
#[derive(Debug)]
pub(crate) struct Told {
    pub(super) between: Between,
    /// The request, and the byte of it that this is about.
    pub(super) at: Place,
    pub(super) what: What,
}

/// What became of a request.
#[derive(Clone, Debug)]
pub(crate) enum What {
    /// It is done.
    Done,
    /// Some of the bytes it brings back.
    Bytes(Vec<u8>),
    /// The pair has no receive for it, and asks for this wait.
    NoReceive(u8),
    /// It asks for what it may not have.
    Refused(Status),
    /// It is the next the pair takes: a later one came, so this one was lost.
    Expected,
}

/// A message between two cards.
#[derive(Debug)]
pub(super) enum Roce {
    Train(Train),
    Told(Told),
}

/// Bytes that came and are not in memory yet, and where in their request they belong.
#[derive(Debug)]
pub(super) struct Chunk {
    pub(super) at: u64,
    pub(super) bytes: Vec<u8>,
    /// How long the card takes to bring it to memory.
    pub(super) takes: Window,
}

/// Cuts bytes that came for `at` into the pieces the card writes them in, of whole lines of the
/// registration they go to, `base + at` bytes into it. In a scheduled run one train in eight is
/// cut, into up to four pieces, and others run between them; the rest are there as they come.
pub(super) fn cut(base: u64, at: u64, mut bytes: Vec<u8>, out: &mut Outbox<'_, RdmaNic>) -> Vec<Chunk> {
    if bytes.is_empty() {
        return Vec::new();
    }
    let mut cuts = Vec::new();
    let first = LINE - base.wrapping_add(at) % LINE;
    let len = bytes.len() as u64;
    if out.is_alone() && len > first && out.draw(0..8) == 0 {
        let lines = (len - first).div_ceil(LINE);
        let more = out.draw(1..4);
        cuts.extend((0..more).map(|_| first + out.draw(0..lines) * LINE));
        cuts.sort_unstable();
        cuts.dedup();
    }
    let most = if cuts.is_empty() { 0 } else { 50 + len / 32 };
    let takes = Window::new(Duration::ZERO, Duration::from_nanos(most));
    let mut chunks = Vec::new();
    for from in cuts.into_iter().rev() {
        let tail = bytes.split_off(usize::try_from(from).unwrap_or(usize::MAX).min(bytes.len()));
        chunks.push(Chunk { at: at + from, bytes: tail, takes });
    }
    chunks.push(Chunk { at, bytes, takes });
    chunks
}

/// Takes one of the chunks: any, in a scheduled run.
pub(super) fn any_of(chunks: &mut Vec<Chunk>, out: &mut Outbox<'_, RdmaNic>) -> Option<Chunk> {
    let n = chunks.len() as u64;
    (n > 0).then(|| chunks.swap_remove(usize::try_from(out.draw(0..n)).unwrap_or(0)))
}

/// The part of `pieces` that holds the `len` bytes from `at` on.
pub(super) fn part(pieces: &[Piece], at: u64, len: u64) -> Vec<Piece> {
    let (mut skip, mut left) = (at, len);
    let mut out = Vec::new();
    for p in pieces {
        let here = u64::from(p.len);
        if skip >= here {
            skip -= here;
            continue;
        }
        let takes = (here - skip).min(left);
        if takes == 0 {
            break;
        }
        out.push(Piece {
            addr: p.addr + skip,
            len: u32::try_from(takes).unwrap_or(u32::MAX),
            key: p.key,
        });
        (skip, left) = (0, left - takes);
    }
    out
}

/// How many bytes a packet of `mtu` carries.
const fn carries(mtu: ibv_mtu) -> u32 {
    match mtu.0 {
        code @ 1..=5 => 128 << code,
        _ => 1024,
    }
}

impl RdmaNic {
    /// The largest packet the port's link takes.
    pub(super) fn active_mtu(&self, out: &Outbox<'_, Self>) -> ibv_mtu {
        let fits = out.mtu(self.end).saturating_sub(HEADERS);
        let sizes = [ibv_mtu::MTU_4096, ibv_mtu::MTU_2048, ibv_mtu::MTU_1024, ibv_mtu::MTU_512];
        sizes.into_iter().find(|m| carries(*m) <= fits).unwrap_or(ibv_mtu::MTU_256)
    }

    /// How many bytes the next train of a pair of path MTU `mtu` takes of the `left` there are:
    /// drawn in a scheduled run, so that a cut falls between any two packets over the seeds.
    pub(super) fn train(&self, mtu: ibv_mtu, left: u64, out: &mut Outbox<'_, Self>) -> u64 {
        let packet = carries(mtu);
        let on_wire = u64::from(packet + HEADERS + AROUND);
        let fits = out.queue(self.end).map_or(u64::MAX, |q| q / 2 / on_wire);
        let most = u64::from(TRAIN / packet).min(fits).min(left.div_ceil(packet.into())).max(1);
        let packets = if out.is_alone() { out.draw(1..most + 1) } else { most };
        left.min(packets * u64::from(packet))
    }

    /// Puts a message of `len` bytes of data on the link, and answers when the last of it left.
    pub(super) fn say(&self, (from, to): (LinkAddress, LinkAddress), mtu: ibv_mtu, message: Roce, out: &mut Outbox<'_, Self>) -> Timestamp {
        let (between, len) = match &message {
            Roce::Train(t) => (t.between, t.bytes.len()),
            Roce::Told(t) => (t.between, if let What::Bytes(b) = &t.what { b.len() } else { 0 }),
        };
        let len = u32::try_from(len).unwrap_or(u32::MAX);
        let packet = carries(mtu);
        let size = Size {
            wire_len: len + len.div_ceil(packet).max(1) * (HEADERS + AROUND),
            unit: len.min(packet) + HEADERS,
        };
        let flow = u64::from(between.from) << 32 | u64::from(between.to);
        out.send(self.end, Parcel::message(ROCE, Route { from, to, flow }, size, message))
    }
}

#[cfg(test)]
mod tests {
    use super::{Piece, part};

    #[test]
    fn a_part_of_the_pieces_starts_and_ends_inside_them() {
        let pieces = [(100, 10), (500, 0), (200, 20), (300, 5)].map(|(addr, len)| Piece { addr, len, key: 1 });
        let of = |at, len| part(&pieces, at, len).iter().map(|p| (p.addr, p.len)).collect::<Vec<_>>();
        assert_eq!(of(0, 35), [(100, 10), (200, 20), (300, 5)]);
        assert_eq!(of(4, 10), [(104, 6), (200, 4)]);
        assert_eq!(of(10, 20), [(200, 20)]);
        assert_eq!(of(29, 3), [(219, 1), (300, 2)]);
        assert_eq!(of(0, 0), []);
    }
}
