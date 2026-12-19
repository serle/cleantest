//! A card's `ports:` as the simulated network reads them: the cable between two ports, their
//! queues and latency, what the card can do, and how an `AF_XDP` socket's release goes wrong.
//!
//! ```yaml
//! world:
//!   host:
//!     devices:
//!       - nic:
//!           ports:
//!             - { name: eth0, address: 10.0.0.1/24, cable: eth1, queues: 4, zero_copy: true, xsk: { release_delay: 2ms } }
//!             - { name: eth1, queue: { rebind_by_other: at_close } }
//! ```

use core::net::Ipv4Addr;
use std::{format, string::String, vec::Vec};

use serde::Deserialize;

use super::{
    HostDecl, OwnAddresses, PortDecl,
    convert::{HostDeclError, value},
    ring::{SpanDecl, span},
};
use crate::network::{NetTiming, PortAddress, PortSpec, XskSpec};

/// The most queues a port declares.
const MAX_QUEUES: u32 = 1024;

/// `xsk:` of a port.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct XskDecl {
    /// How long after the last close the kernel releases the queue.
    #[serde(default)]
    release_delay: Option<SpanDecl>,
    /// Another descriptor holds each socket.
    #[serde(default)]
    extra_ref: bool,
}

/// `queue:` of a port.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct QueueDecl {
    /// `at_close`: another program binds the queue as soon as a socket's release frees it.
    #[serde(default)]
    rebind_by_other: Option<String>,
}

impl HostDecl {
    /// Every port the cards declare, in order, its times `timing`'s where it gives none.
    ///
    /// # Errors
    ///
    /// A name used twice or the loopback's, a cable to a port not declared or already cabled, a
    /// queue count out of range, a duration that is none.
    pub(crate) fn ports(&self, timing: NetTiming) -> Result<Vec<PortSpec>, HostDeclError> {
        let mut out: Vec<PortSpec> = Vec::new();
        for (i, entry) in self.devices.iter().flatten().enumerate() {
            for (kind, d) in entry {
                for (k, p) in d.ports.iter().enumerate() {
                    let key = format!("devices[{i}].{kind}.ports[{k}]");
                    if p.name == "lo" || out.iter().any(|o| o.name == p.name) {
                        return Err(value(format!("{key}.name"), format!("`{}` names another interface", p.name)));
                    }
                    out.push(port(&key, p, timing)?);
                }
            }
        }
        for p in &out {
            let Some(far) = &p.link else { continue };
            let key = format!("devices: port {}.cable", p.name);
            if *far == p.name {
                continue;
            }
            let Some(end) = out.iter().find(|o| o.name == *far) else {
                return Err(value(key, format!("`{far}` is no other declared port")));
            };
            let elsewhere = end.link.as_ref().is_some_and(|l| *l != p.name);
            let shared = out.iter().any(|o| o.name != p.name && o.link.as_ref() == Some(far));
            let claimed = out.iter().any(|o| o.name != *far && o.link.as_ref() == Some(&p.name));
            if elsewhere || shared || claimed {
                return Err(value(key, "a cable has two ends: one of them is already cabled to another port"));
            }
        }
        for (k, p) in out.iter().enumerate() {
            let twice = |o: &&PortSpec| o.address.zip(p.address).is_some_and(|(a, b)| a.ip == b.ip || a.mac == b.mac);
            if let Some(o) = out[..k].iter().find(twice) {
                return Err(value(format!("devices: port {}.address", p.name), format!("port `{}` has it too", o.name)));
            }
        }
        Ok(out)
    }
    /// Whether what goes from one address of the machine to another travels its links.
    pub(crate) fn own_over_links(&self) -> bool {
        self.own_addresses == OwnAddresses::OverLinks
    }
}

/// The kernel's addresses on a port, if it has one.
fn address(key: &str, p: &PortDecl) -> Result<Option<PortAddress>, HostDeclError> {
    let Some(text) = &p.address else {
        return match p.mac {
            Some(_) => Err(value(format!("{key}.mac"), "the kernel's end of a port is its `address:`: declare both")),
            None => Ok(None),
        };
    };
    let read = || {
        let (ip, prefix) = text.split_once('/')?;
        let prefix = prefix.parse::<u8>().ok().filter(|n| (1..=32).contains(n))?;
        Some((ip.parse::<Ipv4Addr>().ok()?, prefix))
    };
    let one = |ip: &Ipv4Addr| !(ip.is_loopback() || ip.is_multicast() || ip.is_unspecified() || ip.is_broadcast());
    let Some((ip, prefix)) = read().filter(|(ip, _)| one(ip)) else {
        return Err(value(
            format!("{key}.address"),
            format!("`{text}` is no IPv4 address of one port with its network's length: write `10.0.0.1/24`"),
        ));
    };
    let [a, b, c, d] = ip.octets();
    let mac = match &p.mac {
        None => [2, 0, a, b, c, d],
        Some(t) => mac_of(t).ok_or_else(|| value(format!("{key}.mac"), format!("`{t}` is no Ethernet address of one card")))?,
    };
    Ok(Some(PortAddress { ip, prefix, mac }))
}

/// `58:a2:e1:00:00:01`, if it is the address of one card.
fn mac_of(text: &str) -> Option<[u8; 6]> {
    let mut pairs = text.split(':').map(|b| u8::from_str_radix(b, 16).ok().filter(|_| b.len() == 2));
    let mut mac = [0; 6];
    for byte in &mut mac {
        *byte = pairs.next()??;
    }
    (pairs.next().is_none() && mac[0] & 1 == 0 && mac != [0; 6]).then_some(mac)
}

fn port(key: &str, p: &PortDecl, timing: NetTiming) -> Result<PortSpec, HostDeclError> {
    let queues = p.queues.unwrap_or(1);
    if !(1..=MAX_QUEUES).contains(&queues) {
        return Err(value(format!("{key}.queues"), format!("a port has 1 to {MAX_QUEUES} queues")));
    }
    let rebind_by_other = match p.queue.rebind_by_other.as_deref() {
        None => false,
        Some("at_close") => true,
        Some(other) => return Err(value(format!("{key}.queue.rebind_by_other"), format!("`{other}` is not `at_close`"))),
    };
    Ok(PortSpec {
        name: p.name.clone(),
        address: address(key, p)?,
        link: p.cable.clone(),
        queues,
        latency: p.latency.as_ref().map_or(Ok(timing.latency), |d| span(d, &format!("{key}.latency")))?,
        zero_copy: p.zero_copy.unwrap_or(false),
        devmem: p.devmem.unwrap_or(false),
        xsk: XskSpec {
            release: p.xsk.release_delay.as_ref().map_or(Ok(timing.release), |d| span(d, &format!("{key}.xsk.release_delay")))?,
            release_declared: p.xsk.release_delay.is_some(),
            extra_ref: p.xsk.extra_ref,
            rebind_by_other,
        },
    })
}
