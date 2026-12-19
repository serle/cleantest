//! The card: one stream of quotes, one point.

use std::{collections::VecDeque, mem};

use cleantest_sim::{
    device::{Declared, Engine, FaultPoint, Outbox, PointRow, Turn, Window},
    provider::{KeysError, library_fakes},
};
use serde::{Deserialize, Deserializer, de::Error as _};

library_fakes! {
    /// The card, with no library of its own.
    name: PROVIDERS,
    cards: [TickCard],
}

/// What can happen to a quote.
#[derive(Clone, Copy, Debug)]
enum Quote {
    /// It comes back as lost.
    Lost,
}

impl FaultPoint for Quote {
    const NAME: &'static str = "quote";
    const OUTCOMES: &'static [&'static str] = &["lost"];
    fn outcome<'de, D: Deserializer<'de>>(_key: &str, value: D) -> Result<Self, D::Error> {
        if bool::deserialize(value)? { Ok(Self::Lost) } else { Err(D::Error::custom("write `lost: true`")) }
    }
}

/// The card's keys in a device entry.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keys {
    latency: Window,
}

/// A quote that came back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stamped {
    /// With its price.
    Price(u64),
    /// Lost on the way.
    Lost,
}

/// The card.
#[derive(Debug)]
pub struct TickCard {
    latency: Window,
    back: VecDeque<Stamped>,
}

impl TickCard {
    /// Posts `price`.
    pub fn post(&self, price: u64, out: &mut Outbox<'_, Self>) {
        out.in_order(("quotes", 0), self.latency, price);
    }
    /// Takes every quote that has come back.
    pub fn take(&mut self) -> VecDeque<Stamped> {
        mem::take(&mut self.back)
    }
}

impl Engine for TickCard {
    const KIND: &'static str = "nic";
    const DRIVERS: &'static [&'static str] = &["tickcard"];
    const POINTS: &'static [PointRow] = &[Quote::ROW];
    type Keys = Keys;
    type Work = u64;

    fn plug(_: &Declared, keys: Keys, _: &mut Outbox<'_, Self>) -> Result<Self, KeysError> {
        Ok(Self {
            latency: keys.latency,
            back: VecDeque::new(),
        })
    }
    fn look(&mut self, _: &Turn<'_>, _: &mut Outbox<'_, Self>) {}
    fn run(&mut self, price: u64, out: &mut Outbox<'_, Self>) {
        self.back.push_back(match out.reach::<Quote>() {
            Some(Quote::Lost) => Stamped::Lost,
            None => Stamped::Price(price),
        });
    }
}
