//! `toy_more_count(dev)`: the values that have landed on a device the first library opened.

use core::{ffi::c_int, num::NonZeroI32};

use cleantest_sim::provider::{Provider, fake, library_fakes};
use toycard::card_of;
use worldports::{Code, NegatedErrno};

use crate::{
    lamps::Lamps,
    pair::{Half, Left, Right, SameKey, SamePoint},
};

const NO_DEVICE: NonZeroI32 = NonZeroI32::new(19).expect("not zero");

/// `toy_more_count(dev)`: the count, or a negated errno.
#[derive(Debug)]
pub enum Count {}
impl worldports::Call for Count {
    const ENTRY: &'static str = "toymore.count";
}
impl worldports::LibraryCall for Count {
    type Handle = ();
    type Returned = c_int;
    type Fails = NegatedErrno;
    const CODES: &'static [Code] = &[("ENODEV", NO_DEVICE)];
    const MAY_WAIT: bool = false;
    const MOVES_OWNERSHIP: bool = false;
}

worldports::library_calls! {
    "libtoymore.so.1": [Count],
}

library_fakes! {
    /// libtoymore, simulated over `toycard`'s card.
    name: PROVIDERS,
    "libtoymore.so.1": { fakes: [toy_more_count] },
    calls: [library_calls::TABLE],
    cards: [Half<Left>, Half<Right>, Half<SameKey>, Half<SamePoint>, Lamps],
}

/// How many values have landed on the device.
#[fake(entry = Count)]
pub extern "C" fn toy_more_count(e: &Provider<'_>, dev: u64) -> Result<c_int, NonZeroI32> {
    let base = e.library("libtoycard.so.1").ok_or(NO_DEVICE)?;
    let card = card_of(&base, dev).ok_or(NO_DEVICE)?;
    c_int::try_from(e.card(card, |c, _| c.got.len())).map_err(|_| NO_DEVICE)
}
