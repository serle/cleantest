//! The kernel's end of the machine's links: which port a datagram leaves by, the frames it travels
//! in, and what the kernel makes of the frames that arrive.
//!
//! ```text
//!  sendmsg ─▶ a route? ─▶ fits, or may be cut? ─▶ a neighbour known? ─▶ frames ─▶ the fabric
//!             no: ENETUNREACH     no: EMSGSIZE      no: asked for, the frames wait
//!
//!  a frame ─▶ its own address? ─▶ the port's program ─▶ headers right? ─▶ fragments joined ─▶ a socket
//!                                                                              nobody's port ─▶ ICMP back
//! ```
//!
//! A port with no address of the kernel's has none of this: its frames go to its program and its
//! stack's record alone.

use core::{
    mem,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    time::Duration,
};
use std::{
    collections::{BTreeMap, VecDeque},
    format, io,
    vec::Vec,
};

use worldports::{Ecn, MtuDiscover, Timestamp, WallTime};

use super::{
    Later, State, errno,
    packet::{self, EVERY, Head, IPV4, Mac, Packet, Seen, UDP},
    ports::{LOOPBACK, Port, PortAddress},
};
use crate::fabric::{LinkAddress, LinkEnd, Parcel};

/// How long the fragments of a datagram wait for the rest (`net.ipv4.ipfrag_time`).
const FRAGMENT_TIME: Duration = Duration::from_secs(30);
/// The most frames that wait for one neighbour's address (`neigh/default/unres_qlen_bytes` holds
/// about as many of the largest).
const UNRESOLVED: usize = 101;
const TTL: u8 = 64;
/// The time to live of a group's datagrams (`IP_MULTICAST_TTL`).
const GROUP_TTL: u8 = 1;

/// The fragments a datagram has so far.
pub(super) struct Partial {
    since: Timestamp,
    parts: BTreeMap<usize, Vec<u8>>,
    /// The length of the whole, once the last one is here.
    len: Option<usize>,
}

/// What the kernel knows of its links.
pub(super) struct Station {
    /// What one address of the machine sends to another goes over the links.
    pub(super) over_links: bool,
    /// The Ethernet addresses heard of.
    neighbours: BTreeMap<Ipv4Addr, Mac>,
    /// Frames that wait for a neighbour's address, with the port they leave by.
    unresolved: VecDeque<(usize, Ipv4Addr, Vec<u8>)>,
    partial: BTreeMap<(Ipv4Addr, Ipv4Addr, u16, u8), Partial>,
    next_id: u16,
}

impl Station {
    pub(super) const fn new(over_links: bool) -> Self {
        Self {
            over_links,
            neighbours: BTreeMap::new(),
            unresolved: VecDeque::new(),
            partial: BTreeMap::new(),
            next_id: 1,
        }
    }
}

/// How one send's datagrams go out.
#[derive(Clone, Copy, Debug)]
pub(super) struct Departure {
    pub(super) from: SocketAddrV4,
    pub(super) to: SocketAddrV4,
    pub(super) tos: u8,
    pub(super) discover: Option<MtuDiscover>,
    pub(super) segment: Option<u16>,
    pub(super) now: Timestamp,
}

const fn shares(a: PortAddress, ip: Ipv4Addr) -> bool {
    let mask = u32::MAX << (32 - a.prefix as u32);
    a.ip.to_bits() & mask == ip.to_bits() & mask
}

/// The address that every host of `a`'s network answers for.
const fn broadcast(a: PortAddress) -> Ipv4Addr {
    Ipv4Addr::from_bits(a.ip.to_bits() | !(u32::MAX << (32 - a.prefix as u32)))
}

/// Where the link of the port at `port` of the table meets it.
pub(super) const fn end_of(port: usize) -> LinkEnd {
    LinkEnd(port - 1)
}

/// Those of `ports` that the kernel has an address on.
fn addressed(ports: &[Port]) -> impl Iterator<Item = (usize, PortAddress)> {
    ports.iter().enumerate().filter_map(|(at, p)| Some((at, p.spec.address.filter(|_| p.up)?)))
}

/// Whether `ip` is an address of one of `ports`.
pub(super) fn owns(ports: &[Port], ip: Ipv4Addr) -> bool {
    addressed(ports).any(|(_, a)| a.ip == ip)
}

/// The port by which `from` reaches `to`: its own if that leads there, or the one whose network is
/// the narrowest.
pub(super) fn leads(ports: &[Port], from: Ipv4Addr, to: Ipv4Addr) -> Option<usize> {
    let there = || addressed(ports).filter(|(_, a)| shares(*a, to));
    let nearest = || there().reduce(|best, r| if r.1.prefix > best.1.prefix { r } else { best });
    there().find(|(_, a)| a.ip == from).or_else(nearest).map(|(port, _)| port)
}

impl State {
    /// The ports the kernel has an address on.
    fn addressed(&self) -> impl Iterator<Item = (usize, PortAddress)> {
        addressed(&self.ports)
    }

    /// Whether `ip` is an address of one of the machine's ports.
    fn is_own(&self, ip: Ipv4Addr) -> bool {
        owns(&self.ports, ip)
    }

    /// The port a datagram to `to` leaves by, and its sender's address there; `None` for one that
    /// stays inside the machine. `bound` is the address the socket has or asks for.
    pub(super) fn route(&self, bound: IpAddr, to: IpAddr) -> io::Result<Option<(usize, Ipv4Addr)>> {
        let (IpAddr::V4(bound), IpAddr::V4(to)) = (bound, to) else { return Ok(None) };
        if to.is_loopback() || self.addressed().next().is_none() {
            return Ok(None);
        }
        let everywhere = to.is_multicast() || to.is_broadcast();
        if !everywhere && self.is_own(to) && !(self.station.over_links && bound != to && self.is_own(bound)) {
            return Ok(None);
        }
        if bound.is_loopback() {
            return Err(errno(libc::EINVAL));
        }
        let leads = |(_, a): &(usize, PortAddress)| everywhere || shares(*a, to);
        let own = self.addressed().find(|r| r.1.ip == bound && leads(r));
        let nearest = || self.addressed().filter(leads).reduce(|best, r| if r.1.prefix > best.1.prefix { r } else { best });
        let (port, a) = own.or_else(nearest).ok_or_else(|| errno(libc::ENETUNREACH))?;
        Ok(Some((port, if bound.is_unspecified() { a.ip } else { bound })))
    }

    /// Whether `to` is the broadcast address of a network the machine is on.
    pub(super) fn is_broadcast(&self, to: IpAddr) -> bool {
        matches!(to, IpAddr::V4(to) if self.addressed().any(|(_, a)| a.prefix < 31 && broadcast(a) == to))
    }

    /// Whether a socket may have `ip`: `EADDRNOTAVAIL` for one that no port has, where ports have
    /// addresses.
    pub(super) fn may_bind(&self, ip: IpAddr) -> bool {
        let IpAddr::V4(ip) = ip else { return true };
        let free = ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || ip.is_broadcast();
        free || self.is_own(ip) || self.is_broadcast(ip.into()) || self.addressed().next().is_none()
    }

    /// Sends the datagrams of one send out of `port`, a frame for each, or fragments.
    pub(super) fn send_out(&mut self, port: usize, d: &Departure, bytes: &[u8]) -> io::Result<()> {
        let Some(address) = self.ports[port].spec.address else { return Err(errno(libc::ENETUNREACH)) };
        let mtu = self.links.bounds(end_of(port)).0 as usize;
        let step = d.segment.map_or(bytes.len().max(1), usize::from);
        let largest = IPV4 + UDP + step.min(bytes.len());
        let whole = matches!(d.discover, Some(MtuDiscover::Do | MtuDiscover::Probe));
        // Segments are cut by the card, which makes no fragments.
        if largest > mtu && (whole || d.segment.is_some()) {
            return Err(errno(libc::EMSGSIZE));
        }
        let to = *d.to.ip();
        let group = to.is_multicast();
        let mac = if group {
            Some(packet::group_mac(to))
        } else if to.is_broadcast() || self.is_broadcast(to.into()) {
            Some(EVERY)
        } else {
            self.station.neighbours.get(&to).copied().or_else(|| self.links.mac_of(end_of(port), to))
        };
        let mut rest = bytes;
        loop {
            let (one, more) = rest.split_at(step.min(rest.len()));
            let id = self.station.next_id;
            self.station.next_id = id.wrapping_add(1);
            let head = Head {
                macs: (address.mac, mac.unwrap_or(EVERY)),
                from: *d.from.ip(),
                to,
                tos: d.tos,
                ttl: if group { GROUP_TTL } else { TTL },
                id,
                whole: d.discover != Some(MtuDiscover::Dont),
            };
            for frame in packet::udp(&head, (d.from.port(), d.to.port()), one, mtu) {
                if mac.is_some() {
                    self.put_out(port, frame, d.now);
                } else {
                    if self.station.unresolved.len() == UNRESOLVED {
                        self.station.unresolved.pop_front();
                    }
                    self.station.unresolved.push_back((port, to, frame));
                }
            }
            rest = more;
            if rest.is_empty() {
                break;
            }
        }
        if mac.is_none() {
            self.put_out(port, packet::arp_question((address.mac, address.ip), to), d.now);
        }
        Ok(())
    }

    /// One frame of the kernel's, out of `port`.
    fn put_out(&mut self, port: usize, frame: Vec<u8>, now: Timestamp) {
        if let Ok(parcel) = Parcel::frame(frame) {
            self.links.send(end_of(port), parcel, now);
            self.later.push(Later::Links);
        }
    }

    /// Whether the port's card takes a frame for `to` off its link: one with no address of the
    /// kernel's takes every frame.
    pub(super) fn hears(&self, port: usize, frame: &[u8]) -> bool {
        let Some(own) = self.ports[port].spec.address else { return true };
        let Some(to) = frame.first_chunk::<6>() else { return false };
        *to == own.mac || *to == EVERY || to[0] & 1 != 0 && self.groups().any(|g| packet::group_mac(g) == *to)
    }

    fn groups(&self) -> impl Iterator<Item = Ipv4Addr> {
        let of = |ip: &IpAddr| if let IpAddr::V4(g) = ip { Some(*g) } else { None };
        self.udp.values().flat_map(move |s| s.groups().iter().filter_map(of))
    }

    /// A socket joined `group`, or the last one left it: the switch of each of the machine's ports
    /// is told.
    pub(super) fn group_changed(&self, group: IpAddr, now: Timestamp) {
        let IpAddr::V4(group) = group else { return };
        let mac = LinkAddress::Mac(packet::group_mac(group));
        let wanted = self.groups().any(|g| packet::group_mac(g) == packet::group_mac(group));
        for (port, _) in self.addressed() {
            if wanted {
                self.links.join(end_of(port), mac, now);
            } else {
                self.links.leave(end_of(port), mac);
            }
        }
    }

    /// The kernel's stack takes a frame on `port`.
    pub(super) fn stack_in(&mut self, port: usize, frame: &[u8], at: (Timestamp, WallTime)) {
        let Some(own) = self.ports[port].spec.address.filter(|_| port != LOOPBACK) else { return };
        match packet::read(frame) {
            Seen::Other => {}
            Seen::Arp { asks, from, to } => {
                self.neighbour(from, at.0);
                if asks && to == own.ip && from.1 != own.ip {
                    self.put_out(port, packet::arp_answer(own.mac, own.ip, from), at.0);
                }
            }
            Seen::Ip(p) => self.packet_in(port, own, p, at),
        }
    }

    /// `ip` is at `mac`: the frames that waited for it go.
    fn neighbour(&mut self, (mac, ip): (Mac, Ipv4Addr), now: Timestamp) {
        if ip.is_unspecified() || mac[0] & 1 != 0 {
            return;
        }
        self.station.neighbours.insert(ip, mac);
        let (ready, rest) = mem::take(&mut self.station.unresolved).into_iter().partition(|(_, to, _)| *to == ip);
        self.station.unresolved = rest;
        let ready: VecDeque<_> = ready;
        for (port, _, mut frame) in ready {
            frame[..6].copy_from_slice(&mac);
            self.put_out(port, frame, now);
        }
    }

    fn packet_in(&mut self, port: usize, own: PortAddress, p: Packet<'_>, at: (Timestamp, WallTime)) {
        let everywhere = p.to.is_multicast() || p.to.is_broadcast() || self.is_broadcast(p.to.into());
        // A packet from an address of the machine's own is a martian, unless the rules say
        // otherwise.
        let martian = self.is_own(p.from) && !self.station.over_links;
        if martian || !everywhere && !self.is_own(p.to) {
            return;
        }
        if !p.more && p.offset == 0 {
            return self.payload_in(port, own, &p, p.payload, at);
        }
        let key = (p.from, p.to, p.id, p.protocol);
        self.station.partial.retain(|_, f| at.0.saturating_since(f.since) < FRAGMENT_TIME);
        let f = self.station.partial.entry(key).or_insert_with(|| Partial {
            since: at.0,
            parts: BTreeMap::new(),
            len: None,
        });
        if !p.more {
            f.len = Some(p.offset + p.payload.len());
        }
        f.parts.insert(p.offset, p.payload.to_vec());
        let mut whole = Vec::new();
        for (offset, part) in &f.parts {
            if *offset != whole.len() {
                return;
            }
            whole.extend(part);
        }
        if f.len == Some(whole.len()) {
            self.station.partial.remove(&key);
            self.payload_in(port, own, &p, &whole, at);
        }
    }

    /// A whole IPv4 payload, in the packets of which `p` was the last.
    fn payload_in(&mut self, port: usize, own: PortAddress, p: &Packet<'_>, payload: &[u8], (now, wall): (Timestamp, WallTime)) {
        if packet::is_icmp(p.protocol) {
            if let Some((from, to)) = packet::read_port_closed(payload) {
                self.udp_refused(from.into(), to.into());
            }
            return;
        }
        if !packet::is_udp(p.protocol) {
            return;
        }
        let Some((ports, bytes)) = packet::read_udp(p.from, p.to, payload) else {
            return self.note("udp", format!("{} -> {}: a datagram with a wrong checksum", p.from, p.to));
        };
        let (from, to) = (SocketAddrV4::new(p.from, ports.0), SocketAddrV4::new(p.to, ports.1));
        let to_one = !p.to.is_multicast() && !p.to.is_broadcast() && !self.is_broadcast(p.to.into());
        let taken = self.udp_arrived((SocketAddr::V4(from), SocketAddr::V4(to)), bytes, Ecn::from_tos(p.tos), wall);
        if !taken && to_one {
            let back = self.station.neighbours.get(&p.from).copied().or_else(|| self.links.mac_of(end_of(port), p.from));
            let Some(mac) = back else { return };
            let head = Head {
                macs: (own.mac, mac),
                from: p.to,
                to: p.from,
                tos: 0,
                ttl: TTL,
                id: 0,
                whole: false,
            };
            self.put_out(port, packet::port_closed(&head, p, payload), now);
        }
    }
}
