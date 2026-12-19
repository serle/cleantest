//! The numbers a card gives out, by which its peers name what is on it ([`Numbers`]).
//!
//! ```text
//!  key     31 ........ 8  7 .... 0    the index, drawn for each, never one the card gave before
//!          [   index   ][  low   ]    the low byte, drawn too: a window's is the program's after
//!
//!  pair    23 ........... 0           the card's first is drawn, and each next is one more,
//!          [    number    ]           passing over those of the machine's other cards
//! ```
//!
//! They are drawn and not counted from the same start, so that a program that uses one of another
//! card's, or one from before its machine lost its power, names nothing: counted, it would name
//! whatever the same steps made there.

use std::collections::BTreeSet;

use cleantest_sim::device::{Card, Outbox};

use super::RdmaNic;

/// The pair numbers a card gives: 0 and 1 are the fabric's own, and the highest is multicast's.
const PAIRS: core::ops::Range<u32> = 2..0xff_ffff;
/// The indices of keys: 0 is in no key.
const INDICES: core::ops::Range<u64> = 1..1 << 24;

/// What a card has given out since its machine booted.
#[derive(Debug, Default)]
pub(super) struct Numbers {
    last_pair: Option<u32>,
    pairs: BTreeSet<u32>,
    indices: BTreeSet<u64>,
    /// Keys of registrations that are gone, which the card gives again where its model does.
    spare: Vec<u32>,
}

/// The number after `pair`.
const fn after(pair: u32) -> u32 {
    if pair + 1 < PAIRS.end { pair + 1 } else { PAIRS.start }
}

impl RdmaNic {
    /// A key no live registration or window has. A model that reuses keys gives the last one let
    /// go first, as a program that kept a stale key finds out.
    pub(super) fn new_key(&mut self, out: &mut Outbox<'_, Self>) -> u32 {
        let reuses = self.model.facts.reuses_keys;
        if let Some(key) = reuses.then(|| self.numbers.spare.pop()).flatten() {
            return key;
        }
        loop {
            let index = out.draw(INDICES);
            if self.numbers.indices.insert(index) {
                let key = index << 8 | out.draw(0..0x100);
                return u32::try_from(key).expect("an index of 24 bits, and a byte");
            }
        }
    }

    /// The card may give `key` again.
    pub(super) fn spare_key(&mut self, key: u32) {
        self.numbers.spare.push(key);
    }

    /// A pair's number, of any process: none of `cards`, the machine's, gave it before, so that
    /// the peer of a dead pair finds no other there.
    pub(super) fn new_pair(&mut self, cards: &[Card<Self>], out: &mut Outbox<'_, Self>) -> u32 {
        let others: Vec<_> = cards.iter().filter(|card| **card != out.me()).copied().collect();
        let mut number = match self.numbers.last_pair {
            Some(last) => after(last),
            None => u32::try_from(out.draw(PAIRS.start.into()..PAIRS.end.into())).expect("24 bits"),
        };
        while self.numbers.pairs.contains(&number) || others.iter().any(|card| out.other(*card, |nic, _| nic.numbers.pairs.contains(&number))) {
            number = after(number);
        }
        self.numbers.pairs.insert(number);
        self.numbers.last_pair = Some(number);
        number
    }
}
