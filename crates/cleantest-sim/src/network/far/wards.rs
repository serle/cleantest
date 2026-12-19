//! The two directions of a connection: what is kept of each, with no time and no peer.

use core::mem;
use std::{collections::VecDeque, sync::Arc};

use super::{
    STORE, TRAIN,
    half::{Got, Half, Put},
};

/// What reading or writing a half came to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Moved {
    Nothing,
    Some,
    /// The program is gone, and bytes are left that nobody will read.
    Broken,
}

/// The bytes towards the program.
#[derive(Debug, Default)]
pub(super) struct Inward {
    store: VecDeque<u8>,
    /// The next offset wanted.
    pub(super) wanted: u64,
    /// The room the peer was last told.
    told: u64,
    /// The peer's end is taken: nothing comes after it.
    pub(super) ended: bool,
    /// The program shut its reading side.
    pub(super) shut: bool,
    /// Bytes came after that, which nobody will read.
    pub(super) dropped: bool,
    /// The half's writing side is shut: the program sees the end.
    passed: bool,
}

impl Inward {
    /// Takes what starts exactly at the next byte wanted, and fits; answers whether it did.
    pub(super) fn take(&mut self, at: u64, bytes: &[u8], end: bool) -> bool {
        if at != self.wanted || self.ended || bytes.len() > STORE - self.store.len() {
            return false;
        }
        self.wanted += bytes.len() as u64 + u64::from(end);
        self.ended = end;
        if self.shut {
            self.dropped |= !bytes.is_empty();
        } else {
            self.store.extend(bytes);
        }
        true
    }

    /// Whether `len` bytes from `at` hold one that was not taken before.
    pub(super) const fn is_news(&self, at: u64, len: usize) -> bool {
        len > 0 && at + len as u64 > self.wanted
    }

    /// Moves bytes to the program, and then the end.
    pub(super) fn deliver<H: Half>(&mut self, half: &mut H) -> Moved {
        let mut moved = Moved::Nothing;
        while let (front @ [_, ..], _) = self.store.as_slices() {
            match half.put(front) {
                Put::Taken(0) => return moved,
                Put::Taken(n) => drop(self.store.drain(..n)),
                Put::Broken => return Moved::Broken,
            }
            moved = Moved::Some;
        }
        if (self.ended || self.shut) && !mem::replace(&mut self.passed, true) {
            half.shut_writing();
            moved = Moved::Some;
        }
        moved
    }

    /// Whether the program has been given everything there is for now.
    pub(super) fn is_empty(&self) -> bool {
        self.store.is_empty()
    }

    /// How far the peer may send.
    pub(super) fn room(&mut self) -> u64 {
        self.told = self.wanted + (STORE - self.store.len()) as u64;
        self.told
    }

    /// Whether the peer believes there is less room than one segment takes, and there is more.
    pub(super) fn grew(&self) -> bool {
        let known = self.told.saturating_sub(self.wanted);
        !self.ended && known < TRAIN as u64 && (STORE - self.store.len()) as u64 > known
    }
}

/// The bytes from the program.
#[derive(Debug, Default)]
pub(super) struct Outward {
    /// From `acked` on: what the peer has not acknowledged.
    store: VecDeque<u8>,
    pub(super) acked: u64,
    /// The next offset to send. A timer takes it back to `acked`.
    next: u64,
    /// The furthest offset ever sent.
    furthest: u64,
    room: u64,
    /// The program writes no more: the end follows the store.
    pub(super) ending: bool,
    /// The peer has the end.
    pub(super) ended: bool,
    /// After a timer one segment goes, and the rest once it is answered.
    feeling: bool,
}

/// What an acknowledgement changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Heard {
    /// It speaks of bytes never sent.
    Nonsense,
    Nothing,
    /// It took bytes off the store, or gave room to one that waited for it.
    Progress,
}

impl Outward {
    /// Takes from the program what there is room for.
    pub(super) fn pull<H: Half>(&mut self, half: &mut H) -> Moved {
        let mut moved = Moved::Nothing;
        let mut piece = [0; 4096];
        while !self.ending && self.store.len() < STORE {
            let most = piece.len().min(STORE - self.store.len());
            match half.get(&mut piece[..most]) {
                Got::Bytes(n) => self.store.extend(&piece[..n]),
                Got::Nothing => return moved,
                Got::End => self.ending = true,
                Got::Broken => return Moved::Broken,
            }
            moved = Moved::Some;
        }
        moved
    }

    /// The next bytes to send: where they start, and whether the end is with them. `most` is asked
    /// for the longest segment once there is something to send.
    pub(super) fn cut(&mut self, most: impl FnOnce() -> usize) -> Option<(u64, Arc<[u8]>, bool)> {
        let sent = self.next - self.acked;
        if self.ended || (self.feeling && sent > 0) {
            return None;
        }
        let sent = usize::try_from(sent).ok().filter(|sent| *sent <= self.store.len())?;
        let left = self.store.len() - sent;
        let room = usize::try_from(self.room.saturating_sub(self.next)).unwrap_or(usize::MAX);
        let open = left.min(room);
        let n = if open == 0 { 0 } else { open.min(most()) };
        let end = self.ending && n == left;
        if n == 0 && !end {
            return None;
        }
        let at = self.next;
        self.next += n as u64 + u64::from(end);
        self.furthest = self.furthest.max(self.next);
        let (front, back) = self.store.as_slices();
        let first = sent.min(front.len())..(sent + n).min(front.len());
        let second = sent.saturating_sub(front.len())..(sent + n).saturating_sub(front.len());
        let bytes = [&front[first], &back[second]].concat();
        Some((at, bytes.into(), end))
    }

    /// Goes back to the first byte not acknowledged.
    pub(super) const fn go_back(&mut self) {
        self.next = self.acked;
        self.feeling = true;
    }

    /// "I have everything before `upto`; send up to `room`."
    pub(super) fn heard(&mut self, upto: u64, room: u64) -> Heard {
        if upto > self.furthest {
            return Heard::Nonsense;
        }
        let waited = self.waits_for_room();
        let more = room > self.room;
        self.room = self.room.max(room);
        if upto <= self.acked {
            return if waited && more { Heard::Progress } else { Heard::Nothing };
        }
        let news = usize::try_from(upto - self.acked).unwrap_or(usize::MAX);
        self.ended = news > self.store.len();
        self.store.drain(..news.min(self.store.len()));
        self.acked = upto;
        self.next = self.next.max(upto);
        self.feeling = false;
        Heard::Progress
    }

    /// The offset after the last byte taken from the program.
    pub(super) fn taken(&self) -> u64 {
        self.acked + self.store.len() as u64
    }

    /// Whether something is sent and not acknowledged, or is yet to be sent.
    pub(super) fn owes(&self) -> bool {
        !self.store.is_empty() || (self.ending && !self.ended)
    }

    /// Whether everything sent is acknowledged, and the rest waits for room.
    pub(super) fn waits_for_room(&self) -> bool {
        !self.store.is_empty() && self.next == self.acked && self.room <= self.acked
    }

    /// Drops what was not delivered.
    pub(super) fn give_up(&mut self) {
        self.store = VecDeque::new();
        (self.ending, self.ended) = (true, true);
    }
}
