//! A card with a lamp on each of its ports, which flashes numbers at the far end's ([`Lamps`]).

use core::{
    net::{IpAddr, Ipv4Addr},
    sync::atomic::{AtomicBool, Ordering},
};

use cleantest_sim::{
    device::{Declared, Engine, Outbox, Turn},
    fabric::{LinkAddress, LinkEnd, Parcel, Route, Size},
    provider::KeysError,
};
use serde::Deserialize;

const LIGHT: &str = "light";

/// The card: what it saw, by the port it saw it at.
#[derive(Debug)]
pub struct Lamps {
    ends: Vec<LinkEnd>,
    /// Each number that was flashed at it, with the port's place in the entry.
    pub seen: Vec<(usize, u64)>,
    /// Each cable that was pulled out, or plugged in, with the port's place in the entry.
    pub cables: Vec<(usize, bool)>,
}

/// Its own key.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LampsKeys {
    /// Whether it has a fuse, and cannot be plugged in while that is [`BLOWN`].
    #[serde(default)]
    fuse: bool,
}

/// Whether the fuse of every card that has one is blown.
pub static BLOWN: AtomicBool = AtomicBool::new(false);

impl Lamps {
    /// Flashes `number` from the port at `port` of the entry.
    pub fn flash(&self, port: usize, number: u64, out: &mut Outbox<'_, Self>) {
        let everyone = LinkAddress::Ip(IpAddr::V4(Ipv4Addr::BROADCAST));
        let route = Route {
            from: everyone,
            to: everyone,
            flow: 0,
        };
        out.send(self.ends[port], Parcel::message(LIGHT, route, Size { wire_len: 8, unit: 8 }, number));
    }
    /// The place in the entry of the port at `end`; past the last for an end that is not the card's.
    fn port(&self, end: LinkEnd) -> usize {
        self.ends.iter().position(|e| *e == end).unwrap_or(self.ends.len())
    }
}

impl Engine for Lamps {
    const KIND: &'static str = "nic";
    const DRIVERS: &'static [&'static str] = &["toy_lamps"];
    const SPEAKS: &'static [&'static str] = &[LIGHT];
    type Keys = LampsKeys;
    type Work = ();

    fn plug(card: &Declared, keys: LampsKeys, _: &mut Outbox<'_, Self>) -> Result<Self, KeysError> {
        if keys.fuse && BLOWN.load(Ordering::Relaxed) {
            return Err(KeysError::new("fuse", "it is blown"));
        }
        Ok(Self {
            ends: card.ends.clone(),
            seen: Vec::new(),
            cables: Vec::new(),
        })
    }
    fn look(&mut self, turn: &Turn<'_>, _: &mut Outbox<'_, Self>) {
        if let Turn::Link { end, up } = turn {
            self.cables.push((self.port(*end), *up));
        }
    }
    fn run(&mut self, (): (), _: &mut Outbox<'_, Self>) {}
    fn arrive(&mut self, end: LinkEnd, parcel: Parcel, _: &mut Outbox<'_, Self>) -> Option<Parcel> {
        let Some(number) = parcel.value() else { return Some(parcel) };
        self.seen.push((self.port(end), *number));
        None
    }
}
