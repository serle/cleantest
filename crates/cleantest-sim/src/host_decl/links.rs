//! `world.links:`: what joins the machine's ports and cards, and what it does to what it carries.
//!
//! ```yaml
//! world:
//!   links:
//!     - { cable: [eth0, eth1], latency: [1us, 5us], bandwidth: 25Gb/s, queue: 256KiB }
//!     - { switch: [eth2, eth3, mlx5_0], mtu: 9000, loss: 0.1%, join_delay: 2ms }
//! ```

use core::{ops::RangeInclusive, time::Duration};
use std::{collections::BTreeSet, format, string::String, vec::Vec};

use serde::Deserialize;

use super::{
    HostDecl, SizeDecl,
    convert::{HostDeclError, count},
    ring::{SpanDecl, span},
};
use crate::{
    WorldError,
    device::CardDecl,
    error::refused,
    fabric::{EndSpec, FrameFaults, LinkRules, LinkSpec, USUAL_MTU},
    network::{NetTiming, PortSpec},
    os::ring::Span,
    points::parts_of,
};

/// The MTUs a link may have: IPv4's least, and the largest of Ethernet's jumbo frames.
const MTUS: RangeInclusive<u32> = 576..=9978;

/// One link: a cable between two ends, or a switch between any number.
///
/// An end is `<machine>.<port or card>`, or among several machines the name alone of one that has
/// one end. The values are written as under `links:` in YAML, and what is left out is a good line's.
///
/// ```
/// use cleantest_sim::several::{DatagramDecl, LinkDecl};
///
/// let line = LinkDecl {
///     latency: Some(["5us", "50us"].into()),
///     datagram: DatagramDecl { loss: Some("10%".into()), ..DatagramDecl::default() },
///     ..LinkDecl::switch(["feed", "standby", "desk"])
/// };
/// # assert!(line.cable.is_none());
/// ```
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct LinkDecl {
    /// Its two ends; one end twice is a plug that turns everything round.
    pub cable: Option<[String; 2]>,
    /// Its ends, two or more. A link is a cable or a switch, and not both.
    pub switch: Option<Vec<String>>,
    /// How long a parcel is on its way: `5us`, or the least and the most.
    pub latency: Option<SpanDecl>,
    /// How much an end sends in a second: `25Gb/s`.
    pub bandwidth: Option<String>,
    /// How much waits where the line is busy; what finds it full is lost.
    pub queue: Option<SizeDecl>,
    /// Whether what finds the queue full waits, in place of being lost.
    pub lossless: bool,
    /// The largest frame in bytes; 1500 by default.
    pub mtu: Option<u32>,
    /// The part of all parcels that is lost: `0.1%`. TCP sends its own again.
    pub loss: Option<String>,
    /// What happens to datagrams alone.
    pub datagram: DatagramDecl,
    /// What happens to the bytes of a parcel.
    pub corrupt: CorruptDecl,
    /// How long after an end has joined a multicast group a switch sends it the group's datagrams.
    pub join_delay: Option<SpanDecl>,
}

impl LinkDecl {
    /// Returns a cable between two ends.
    #[must_use]
    pub fn cable(one: &str, other: &str) -> Self {
        Self {
            cable: Some([one.into(), other.into()]),
            ..Self::default()
        }
    }
    /// Returns a switch between `ends`.
    #[must_use]
    pub fn switch<'a>(ends: impl IntoIterator<Item = &'a str>) -> Self {
        Self {
            switch: Some(ends.into_iter().map(String::from).collect()),
            ..Self::default()
        }
    }
}

/// `datagram:` of a link: what happens to its frames.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct DatagramDecl {
    /// The part that is lost: `10%`.
    pub loss: Option<String>,
    /// How many later ones may overtake one.
    pub reorder: Option<u8>,
    /// The part that arrives twice.
    pub duplicate: Option<String>,
}

/// `corrupt:` of a link.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct CorruptDecl {
    /// The part whose bytes are changed on the way so that no checksum shows it.
    pub slips_past: Option<String>,
}

/// What one machine has for links to join.
pub(crate) struct Side<'a> {
    /// The machine's name; empty when it is alone.
    pub(crate) machine: &'a str,
    pub(crate) cards: &'a [CardDecl],
    pub(crate) ports: &'a [PortSpec],
}

impl Side<'_> {
    /// Its ends, every one of its ports and then every one of its cards that has none. It is the
    /// one at `place` among the machines.
    fn ends(&self, place: usize) -> Vec<EndSpec> {
        let on = |end: usize| {
            self.cards
                .iter()
                .enumerate()
                .filter(move |(_, c)| c.declared.ends.iter().any(|e| e.0 == end))
                .map(|(at, c)| (at, c.row.speaks))
                .collect()
        };
        let port = |(at, p): (usize, &PortSpec)| EndSpec {
            name: self.named(&p.name),
            machine: place,
            // The loopback is the first interface.
            port: Some(at + 1),
            cards: on(at),
            latency: p.latency,
        };
        let card = |(at, name): (usize, String)| EndSpec {
            name: self.named(&name),
            machine: place,
            port: None,
            cards: on(self.ports.len() + at),
            latency: NetTiming::ADVERSARIAL.latency,
        };
        let portless = HostDecl::portless(self.cards).into_iter().enumerate().map(card);
        self.ports.iter().enumerate().map(port).chain(portless).collect()
    }
    /// The name of its end `end` among those of all machines.
    fn named(&self, end: &str) -> String {
        if self.machine.is_empty() { end.into() } else { format!("{}.{end}", self.machine) }
    }
}

/// The ends of `machines`, one machine after the other, and the links that join them: those its
/// ports' `cable:` declare, and `links`, whose key is `key`.
///
/// # Errors
///
/// A link with an end that is none, or is joined already, or whose two ends have no protocol in
/// common; a value out of its range.
pub(crate) fn wiring(key: &str, links: &[LinkDecl], machines: &[Side<'_>]) -> Result<(Vec<EndSpec>, Vec<LinkSpec>), WorldError> {
    let mut ends = Vec::new();
    let mut out: Vec<LinkSpec> = Vec::new();
    for (place, side) in machines.iter().enumerate() {
        let first = ends.len();
        ends.extend(side.ends(place));
        for (at, p) in side.ports.iter().enumerate() {
            let Some(far) = p.link.as_ref().and_then(|far| side.ports.iter().position(|o| o.name == *far)) else {
                continue;
            };
            if !out.iter().any(|l| l.ends.contains(&(first + at))) {
                out.push(LinkSpec {
                    key: format!("world.host.devices: port {}.cable", side.named(&p.name)),
                    ends: Vec::from([first + at, first + far]),
                    switch: false,
                    rules: LinkRules::default(),
                });
            }
        }
    }
    let names: Vec<&str> = machines.iter().map(|m| m.machine).collect();
    for (i, l) in links.iter().enumerate() {
        let key = format!("{key}[{i}]");
        let link = l.read(&key, &ends, &names)?;
        if let Some(twice) = link.ends.iter().find(|e| out.iter().any(|o| o.ends.contains(e))) {
            return Err(refused(key, format!("`{}` is joined by another link already: an end has one", ends[*twice].name)));
        }
        out.push(link);
    }
    Ok((ends, out))
}

impl LinkDecl {
    fn read(&self, key: &str, ends: &[EndSpec], machines: &[&str]) -> Result<LinkSpec, WorldError> {
        let (names, what) = match (&self.cable, &self.switch) {
            (Some(two), None) => (two.as_slice(), "cable"),
            (None, Some(many)) if many.len() >= 2 => (many.as_slice(), "switch"),
            (None, Some(_)) => return Err(refused(format!("{key}.switch"), "a switch joins two ends or more")),
            _ => return Err(refused(key, "a link is a `cable: [a, b]` or a `switch: [a, b, c]`, one of the two")),
        };
        let at = |name: &String| {
            let found = ends.iter().position(|e| e.name == *name);
            // A machine's name alone is its one end.
            let place = machines.iter().position(|m| !m.is_empty() && m == name);
            let of_machine: Vec<usize> = (0..ends.len()).filter(|e| Some(ends[*e].machine) == place).collect();
            if found.is_none() && of_machine.len() > 1 {
                let all: Vec<&str> = of_machine.iter().map(|e| ends[*e].name.as_str()).collect();
                return Err(refused(format!("{key}.{what}"), format!("`{name}` has several ends; name the one: {all:?}")));
            }
            found.or_else(|| of_machine.first().copied()).ok_or_else(|| {
                let all: Vec<&str> = ends.iter().map(|e| e.name.as_str()).collect();
                refused(
                    format!("{key}.{what}"),
                    format!("`{name}` is no port, and no card without named ports that speaks on a link; there are {all:?}"),
                )
            })
        };
        let mut joined = names.iter().map(at).collect::<Result<Vec<usize>, _>>()?;
        let distinct: BTreeSet<usize> = joined.iter().copied().collect();
        if what == "switch" && distinct.len() < joined.len() {
            return Err(refused(format!("{key}.switch"), "it names an end twice"));
        }
        let speaks: Vec<BTreeSet<&str>> = joined.iter().map(|e| ends[*e].speaks()).collect();
        if let Some(alone) = (0..joined.len()).find(|i| !(0..joined.len()).any(|j| (i != &j || distinct.len() == 1) && !speaks[*i].is_disjoint(&speaks[j]))) {
            let why = format!("`{}` speaks {:?}, which no other end of the link does", ends[joined[alone]].name, speaks[alone]);
            return Err(refused(format!("{key}.{what}"), why));
        }
        joined.dedup();
        if self.join_delay.is_some() && what == "cable" {
            return Err(refused(format!("{key}.join_delay"), "a cable has no groups to join: a switch does"));
        }
        Ok(LinkSpec {
            key: key.into(),
            ends: joined,
            switch: what == "switch",
            rules: self.rules(key)?,
        })
    }

    fn rules(&self, key: &str) -> Result<LinkRules, WorldError> {
        let time = |d: &Option<SpanDecl>, name: &str| d.as_ref().map(|d| span(d, name).map_err(|e| placed(e, key))).transpose();
        let part = |text: &Option<String>, name: &str| match text {
            None => Ok(0),
            Some(t) => parts_of(t).ok_or_else(|| refused(format!("{key}.{name}"), format!("`{t}` is no part of them: write a percentage from 0.0001% to 100%"))),
        };
        let bandwidth = match &self.bandwidth {
            None => None,
            Some(t) => Some(rate(t).ok_or_else(|| refused(format!("{key}.bandwidth"), format!("`{t}` is no rate: write `25Gb/s`, `800Mb/s` or `64kb/s`")))?),
        };
        if bandwidth.is_none() && (self.queue.is_some() || self.lossless) {
            return Err(refused(key, "nothing waits for a line that is never busy: `queue:` and `lossless:` go with a `bandwidth:`"));
        }
        let mtu = self.mtu.unwrap_or(USUAL_MTU);
        if !MTUS.contains(&mtu) {
            return Err(refused(format!("{key}.mtu"), format!("{mtu} is outside {} to {}", MTUS.start(), MTUS.end())));
        }
        if self.datagram.reorder == Some(0) {
            return Err(refused(format!("{key}.datagram.reorder"), "at least one later frame overtakes; without the key none does"));
        }
        Ok(LinkRules {
            latency: time(&self.latency, "latency")?,
            bandwidth,
            queue: self.queue.as_ref().map(|q| count(q, "queue").map_err(|e| placed(e, key))).transpose()?,
            lossless: self.lossless,
            mtu,
            loss: part(&self.loss, "loss")?,
            frames: FrameFaults {
                loss: part(&self.datagram.loss, "datagram.loss")?,
                reorder: self.datagram.reorder.unwrap_or(0),
                duplicate: part(&self.datagram.duplicate, "datagram.duplicate")?,
            },
            slips_past: part(&self.corrupt.slips_past, "corrupt.slips_past")?,
            join_delay: time(&self.join_delay, "join_delay")?.unwrap_or(Span::exactly(Duration::ZERO)),
        })
    }
}

/// An error of a value the host's keys share with a link's, at the link.
fn placed(e: HostDeclError, link: &str) -> WorldError {
    match e {
        HostDeclError::Value { key, why } => refused(format!("{link}.{key}"), why),
        other => other.into(),
    }
}

/// `25Gb/s` in bits a second.
fn rate(text: &str) -> Option<u64> {
    let units = [("Gb/s", 1_000_000_000), ("Mb/s", 1_000_000), ("kb/s", 1_000)];
    let (number, unit) = units.iter().find_map(|(u, n)| Some((text.strip_suffix(u)?, *n)))?;
    number.trim().parse::<u64>().ok()?.checked_mul(unit).filter(|n| *n > 0)
}

#[cfg(test)]
mod tests {
    use super::rate;

    #[test]
    fn a_rate_is_bits_a_second() {
        assert_eq!(["25Gb/s", "800 Mb/s", "64kb/s"].map(rate), [Some(25_000_000_000), Some(800_000_000), Some(64_000)]);
        assert_eq!(["25", "25GB/s", "0Gb/s", "-1Gb/s", "2.5Gb/s"].map(rate), [None; 5]);
    }
}
