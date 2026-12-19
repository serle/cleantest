//! The addresses nobody declared: a port's, in the network of its link, and a card's, which is its
//! port's.
//!
//! ```text
//!   links: [ { cable: [a, b] }, { switch: [a.mlx0, c] } ]      link 0          link 1
//!   a, machine 1                                               10.0.0.1/24     10.0.1.1/24
//!   b, machine 2                                               10.0.0.2/24
//!   c, machine 3                                                               10.0.1.3/24
//! ```
//!
//! So two ends of one link are always in one network, and two links never are. What is declared
//! always wins.

use core::net::Ipv4Addr;
use std::{
    format,
    string::{String, ToString as _},
    vec::Vec,
};

use serde_json::Value;

use crate::{
    WorldError,
    device::AddressKind,
    error::refused,
    fabric::{EndSpec, LinkSpec},
    network::PortAddress,
    sched::place::MachineId,
    world::build::Plan,
};

/// How far apart two ends of one machine on one link are numbered: past the last machine.
const APART: usize = MachineId::MOST + 1;

/// Gives each port of `plans` on one of `links` an address if it declares none, and each card that
/// needs one its port's. `ends` are those the links join.
///
/// # Errors
///
/// A port past the last address of its link's network; the two ends of a link that have no network
/// in common.
pub(super) fn addresses(plans: &mut [Plan], ends: &[EndSpec], links: &[LinkSpec]) -> Result<(), WorldError> {
    // What each end of a link would have.
    let mut usual: Vec<Option<PortAddress>> = ends.iter().map(|_| None).collect();
    for (nth, link) in links.iter().enumerate() {
        for (i, end) in link.ends.iter().enumerate() {
            let machine = ends[*end].machine;
            let before = link.ends[..i].iter().filter(|e| ends[**e].machine == machine).count();
            let host = u8::try_from(machine + 1 + APART * before).ok().filter(|h| *h < u8::MAX);
            usual[*end] = u8::try_from(nth).ok().zip(host).map(|(net, host)| PortAddress {
                ip: Ipv4Addr::new(10, 0, net, host),
                prefix: 24,
                mac: [2, 0, 10, 0, net, host],
            });
            let Some(port) = ends[*end].port.map(|p| &mut plans[machine].ports[p - 1]) else { continue };
            if port.address.is_none() {
                let none_left = || refused(&*link.key, format!("no address is left in 10.0.0.0/16 for `{}`: declare the port's `address:`", ends[*end].name));
                port.address = Some(usual[*end].ok_or_else(none_left)?);
            }
        }
    }
    for link in links {
        in_one_network(plans, ends, link)?;
    }
    let mut first = 0;
    for (machine, plan) in plans.iter_mut().enumerate() {
        for card in &mut plan.cards {
            let (Some(kind), Some(end), Value::Object(keys)) = (card.row.address, card.declared.ends.first(), &mut card.keys) else {
                continue;
            };
            let port = plan.ports.get(end.0).and_then(|p| p.address);
            if let Some(its) = port.or(usual[first + end.0])
                && !keys.contains_key("address")
            {
                let text = match kind {
                    AddressKind::Ip => its.ip.to_string(),
                    AddressKind::Mac => its.mac.map(|b| format!("{b:02x}")).join(":"),
                };
                keys.insert(String::from("address"), Value::String(text));
            }
        }
        first += ends.iter().filter(|e| e.machine == machine).count();
    }
    Ok(())
}

/// Refuses a link with a port that shares a network with no other: no datagram could use it.
fn in_one_network(plans: &[Plan], ends: &[EndSpec], link: &LinkSpec) -> Result<(), WorldError> {
    let address = |end: &usize| {
        let spec = &ends[*end];
        Some((spec.name.as_str(), plans[spec.machine].ports[spec.port? - 1].address?))
    };
    let all: Vec<_> = link.ends.iter().filter_map(address).collect();
    let meet = |a: &PortAddress, b: &PortAddress| {
        let mask = u32::MAX.checked_shl(32 - u32::from(a.prefix.max(b.prefix))).unwrap_or(0);
        a.ip.to_bits() & mask == b.ip.to_bits() & mask
    };
    for (i, (name, a)) in all.iter().enumerate() {
        let others = || all.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, (_, b))| b);
        if others().next().is_some() && !others().any(|b| meet(a, b)) {
            let each: Vec<String> = all.iter().map(|(n, p)| format!("{n} {}/{}", p.ip, p.prefix)).collect();
            let why = format!("`{name}` has no network in common with another end, so no datagram could use the link: {}", each.join(", "));
            return Err(refused(&*link.key, why));
        }
    }
    Ok(())
}
