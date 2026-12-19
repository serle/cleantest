//! The packets the kernel's side of a port writes and reads: Ethernet, ARP, IPv4 and its fragments,
//! UDP and the ICMP message that a port is closed.

use core::net::{Ipv4Addr, SocketAddrV4};
use std::vec::Vec;

use crate::os::ring::Stream;

/// An Ethernet address.
pub(super) type Mac = [u8; 6];

/// Every station's Ethernet address.
pub(super) const EVERY: Mac = [0xff; 6];
pub(super) const ETHERNET: usize = 14;
pub(super) const IPV4: usize = 20;
pub(super) const UDP: usize = 8;

const TYPE_IPV4: [u8; 2] = [0x08, 0x00];
const TYPE_ARP: [u8; 2] = [0x08, 0x06];
const PROTO_ICMP: u8 = 1;
const PROTO_UDP: u8 = 17;
const DONT_FRAGMENT: u8 = 0x40;
const MORE: u8 = 0x20;

/// The Ethernet address a multicast group's frames go to.
pub(super) const fn group_mac(group: Ipv4Addr) -> Mac {
    let [_, b, c, d] = group.octets();
    [0x01, 0x00, 0x5e, b & 0x7f, c, d]
}

/// The one's complement sum of `parts`, each but the last of an even length.
fn sum(parts: &[&[u8]]) -> u16 {
    let words = parts.iter().flat_map(|p| p.chunks(2)).map(|w| u32::from(w[0]) << 8 | u32::from(w.get(1).copied().unwrap_or(0)));
    let mut total: u32 = 0;
    for w in words {
        total += w;
        total = (total & 0xffff) + (total >> 16);
    }
    let [_, _, high, low] = total.to_be_bytes();
    !u16::from_be_bytes([high, low])
}

/// What the kernel knows of a packet it sends.
#[derive(Clone, Copy, Debug)]
pub(super) struct Head {
    pub(super) macs: (Mac, Mac),
    pub(super) from: Ipv4Addr,
    pub(super) to: Ipv4Addr,
    pub(super) tos: u8,
    pub(super) ttl: u8,
    pub(super) id: u16,
    pub(super) whole: bool,
}

/// An IPv4 packet whose payload starts at `offset` of its datagram, in a frame.
fn ipv4(h: &Head, protocol: u8, payload: &[u8], offset: usize, more: bool) -> Vec<u8> {
    let mut f = Vec::with_capacity(ETHERNET + IPV4 + payload.len());
    f.extend(h.macs.1);
    f.extend(h.macs.0);
    f.extend(TYPE_IPV4);
    let len = u16::try_from(IPV4 + payload.len()).unwrap_or(u16::MAX).to_be_bytes();
    let [hi, lo] = u16::try_from(offset / 8).unwrap_or(0).to_be_bytes();
    let flags = if h.whole { DONT_FRAGMENT } else { 0 } | if more { MORE } else { 0 };
    let id = h.id.to_be_bytes();
    f.extend([0x45, h.tos, len[0], len[1], id[0], id[1], hi | flags, lo, h.ttl, protocol, 0, 0]);
    f.extend(h.from.octets());
    f.extend(h.to.octets());
    let check = sum(&[&f[ETHERNET..]]).to_be_bytes();
    f[ETHERNET + 10..ETHERNET + 12].copy_from_slice(&check);
    f.extend(payload);
    f
}

/// What the checksum of a UDP datagram covers beside the datagram.
fn pseudo(from: Ipv4Addr, to: Ipv4Addr, len: usize) -> [u8; 12] {
    let ([a, b, c, d], [e, f, g, h]) = (from.octets(), to.octets());
    let [i, j] = u16::try_from(len).unwrap_or(u16::MAX).to_be_bytes();
    [a, b, c, d, e, f, g, h, 0, PROTO_UDP, i, j]
}

fn udp_sum(from: Ipv4Addr, to: Ipv4Addr, datagram: &[u8]) -> u16 {
    match sum(&[&pseudo(from, to, datagram.len()), datagram]) {
        0 => 0xffff,
        n => n,
    }
}

/// The frames of one datagram from `ports.0` to `ports.1`: one, or fragments of at most `mtu`.
pub(super) fn udp(h: &Head, ports: (u16, u16), bytes: &[u8], mtu: usize) -> Vec<Vec<u8>> {
    let mut d = Vec::with_capacity(UDP + bytes.len());
    d.extend(ports.0.to_be_bytes());
    d.extend(ports.1.to_be_bytes());
    d.extend(u16::try_from(UDP + bytes.len()).unwrap_or(u16::MAX).to_be_bytes());
    d.extend([0, 0]);
    d.extend(bytes);
    let check = udp_sum(h.from, h.to, &d);
    d[6..8].copy_from_slice(&check.to_be_bytes());
    if IPV4 + d.len() <= mtu {
        return Vec::from([ipv4(h, PROTO_UDP, &d, 0, false)]);
    }
    let h = Head { whole: false, ..*h };
    let each = ((mtu - IPV4) / 8 * 8).max(8);
    let count = d.len().div_ceil(each);
    d.chunks(each).enumerate().map(|(k, part)| ipv4(&h, PROTO_UDP, part, k * each, k + 1 < count)).collect()
}

/// The answer to a datagram for a port nobody has: the datagram's own first bytes, in an ICMP
/// message.
pub(super) fn port_closed(h: &Head, packet: &Packet<'_>, payload: &[u8]) -> Vec<u8> {
    let mut m = Vec::from([3, 3, 0, 0, 0, 0, 0, 0]);
    m.extend(&packet.head[..IPV4]);
    m.extend(payload.iter().take(UDP));
    let check = sum(&[&m]).to_be_bytes();
    m[2..4].copy_from_slice(&check);
    ipv4(h, PROTO_ICMP, &m, 0, false)
}

/// `who has ip?`, to every station.
pub(super) fn arp_question(own: (Mac, Ipv4Addr), ip: Ipv4Addr) -> Vec<u8> {
    arp(1, own, ([0; 6], ip), EVERY)
}

/// The answer to `who has ip?`, from the one that does.
pub(super) fn arp_answer(own: Mac, ip: Ipv4Addr, asker: (Mac, Ipv4Addr)) -> Vec<u8> {
    arp(2, (own, ip), asker, asker.0)
}

fn arp(what: u8, from: (Mac, Ipv4Addr), to: (Mac, Ipv4Addr), at: Mac) -> Vec<u8> {
    let mut f = Vec::from(at);
    f.extend(from.0);
    f.extend(TYPE_ARP);
    f.extend([0, 1, 8, 0, 6, 4, 0, what]);
    for (mac, ip) in [from, to] {
        f.extend(mac);
        f.extend(ip.octets());
    }
    f
}

/// What a frame is to the kernel.
#[derive(Debug)]
pub(super) enum Seen<'a> {
    /// `who has to?`, or the answer to it.
    Arp {
        asks: bool,
        from: (Mac, Ipv4Addr),
        to: Ipv4Addr,
    },
    Ip(Packet<'a>),
    /// A header that does not hold together, or a protocol the kernel here does not speak.
    Other,
}

/// An IPv4 packet with a right header.
#[derive(Debug)]
pub(super) struct Packet<'a> {
    head: &'a [u8],
    pub(super) from: Ipv4Addr,
    pub(super) to: Ipv4Addr,
    pub(super) tos: u8,
    pub(super) protocol: u8,
    pub(super) id: u16,
    /// Where the payload starts in its datagram, and whether more of it follows.
    pub(super) offset: usize,
    pub(super) more: bool,
    pub(super) payload: &'a [u8],
}

fn address(at: &[u8]) -> Ipv4Addr {
    at.first_chunk::<4>().map_or(Ipv4Addr::UNSPECIFIED, |a| Ipv4Addr::from(*a))
}

pub(super) fn read(frame: &[u8]) -> Seen<'_> {
    let Some((ethernet, rest)) = frame.split_first_chunk::<ETHERNET>() else { return Seen::Other };
    let kind = [ethernet[12], ethernet[13]];
    if kind == TYPE_ARP && rest.len() >= 28 && rest[..6] == [0, 1, 8, 0, 6, 4] {
        let mut mac = [0; 6];
        mac.copy_from_slice(&rest[8..14]);
        return Seen::Arp {
            asks: rest[7] == 1,
            from: (mac, address(&rest[14..])),
            to: address(&rest[24..]),
        };
    }
    if kind != TYPE_IPV4 || rest.len() < IPV4 || rest[0] >> 4 != 4 {
        return Seen::Other;
    }
    let head = usize::from(rest[0] & 15) * 4;
    let total = usize::from(u16::from_be_bytes([rest[2], rest[3]]));
    if head < IPV4 || total < head || rest.len() < total || sum(&[&rest[..head]]) != 0 {
        return Seen::Other;
    }
    Seen::Ip(Packet {
        head: &rest[..head],
        from: address(&rest[12..]),
        to: address(&rest[16..]),
        tos: rest[1],
        protocol: rest[9],
        id: u16::from_be_bytes([rest[4], rest[5]]),
        offset: usize::from(u16::from_be_bytes([rest[6] & 0x1f, rest[7]])) * 8,
        more: rest[6] & MORE != 0,
        payload: &rest[head..total],
    })
}

/// A UDP datagram out of a whole IPv4 payload, its checksum right or left out: its ports and bytes.
pub(super) fn read_udp(from: Ipv4Addr, to: Ipv4Addr, payload: &[u8]) -> Option<((u16, u16), &[u8])> {
    let (h, _) = payload.split_first_chunk::<UDP>()?;
    let len = usize::from(u16::from_be_bytes([h[4], h[5]]));
    let datagram = payload.get(..len).filter(|_| len >= UDP)?;
    let unchecked = [h[6], h[7]] == [0, 0];
    (unchecked || sum(&[&pseudo(from, to, len), datagram]) == 0).then(|| {
        let ports = (u16::from_be_bytes([h[0], h[1]]), u16::from_be_bytes([h[2], h[3]]));
        (ports, &datagram[UDP..])
    })
}

/// The datagram an ICMP message says no port took, by its own header: who sent it, and to whom.
pub(super) fn read_port_closed(payload: &[u8]) -> Option<(SocketAddrV4, SocketAddrV4)> {
    if payload.len() < 8 + IPV4 + UDP || payload[..2] != [3, 3] || sum(&[payload]) != 0 {
        return None;
    }
    let (ip, udp) = payload[8..].split_at(IPV4);
    if ip[0] != 0x45 || ip[9] != PROTO_UDP {
        return None;
    }
    let port = |at: usize| u16::from_be_bytes([udp[at], udp[at + 1]]);
    Some((SocketAddrV4::new(address(&ip[12..]), port(0)), SocketAddrV4::new(address(&ip[16..]), port(2))))
}

pub(super) const fn is_udp(protocol: u8) -> bool {
    protocol == PROTO_UDP
}
pub(super) const fn is_icmp(protocol: u8) -> bool {
    protocol == PROTO_ICMP
}

/// Flips one bit of what a frame carries, as damage that no checksum shows does: a UDP datagram's
/// is made right again. Answers the byte and the bit.
pub(crate) fn slip_past(frame: &mut [u8], stream: &mut Stream) -> (usize, u8) {
    let udp = match read(frame) {
        Seen::Ip(p) if is_udp(p.protocol) && p.offset == 0 && !p.more && p.payload.len() > UDP => {
            let start = ETHERNET + p.head.len();
            Some((p.from, p.to, start, start + p.payload.len()))
        }
        _ => None,
    };
    let (from, to) = udp.map_or((ETHERNET.min(frame.len().saturating_sub(1)), frame.len()), |(_, _, start, end)| (start + UDP, end));
    let byte = from + usize::try_from(stream.below((to - from).max(1) as u64)).unwrap_or(0);
    let bit = u8::try_from(stream.below(8)).unwrap_or(0);
    frame[byte] ^= 1 << bit;
    if let Some((a, b, start, end)) = udp
        && frame[start + 6..start + 8] != [0, 0]
    {
        frame[start + 6..start + 8].fill(0);
        let check = udp_sum(a, b, &frame[start..end]);
        frame[start + 6..start + 8].copy_from_slice(&check.to_be_bytes());
    }
    (byte, bit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::vec;

    const HEAD: Head = Head {
        macs: ([2, 0, 0, 0, 0, 1], [2, 0, 0, 0, 0, 2]),
        from: Ipv4Addr::new(10, 0, 0, 1),
        to: Ipv4Addr::new(10, 0, 0, 2),
        tos: 2,
        ttl: 64,
        id: 7,
        whole: true,
    };

    fn packet(frame: &[u8]) -> Packet<'_> {
        match read(frame) {
            Seen::Ip(p) => p,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn a_datagram_comes_out_as_it_went_in_and_one_wrong_bit_shows() {
        let frames = udp(&HEAD, (1000, 2000), b"price", 1500);
        let p = packet(&frames[0]);
        assert_eq!((p.from, p.to, p.tos, p.more), (HEAD.from, HEAD.to, 2, false));
        assert_eq!(read_udp(p.from, p.to, p.payload), Some(((1000, 2000), &b"price"[..])));
        for bit in 0..frames[0].len() * 8 {
            let mut wrong = frames[0].clone();
            wrong[bit / 8] ^= 1 << (bit % 8);
            let reads = matches!(read(&wrong), Seen::Ip(p) if read_udp(p.from, p.to, p.payload).is_some());
            assert_eq!(reads, bit < 12 * 8, "bit {bit}: only the Ethernet addresses are covered by no checksum here");
        }
    }

    #[test]
    fn fragments_fit_the_mtu_and_join_to_the_datagram() {
        let bytes: Vec<u8> = (0..=u8::MAX).cycle().take(4000).collect();
        let frames = udp(&HEAD, (1, 2), &bytes, 1500);
        assert_eq!(frames.iter().map(|f| f.len() - ETHERNET).collect::<Vec<_>>(), [1500, 1500, 1068]);
        let mut whole = vec![];
        for (k, f) in frames.iter().enumerate() {
            let p = packet(f);
            assert_eq!((p.offset, p.more, p.id), (whole.len(), k < 2, 7));
            whole.extend(p.payload);
        }
        assert_eq!(read_udp(HEAD.from, HEAD.to, &whole).map(|(_, b)| b), Some(&bytes[..]));
    }

    #[test]
    fn a_closed_port_names_the_datagram_it_refused() {
        let frames = udp(&HEAD, (1000, 2000), b"x", 1500);
        let refused = {
            let p = packet(&frames[0]);
            port_closed(&HEAD, &p, p.payload)
        };
        let p = packet(&refused);
        assert!(is_icmp(p.protocol));
        assert_eq!(read_port_closed(p.payload), Some((SocketAddrV4::new(HEAD.from, 1000), SocketAddrV4::new(HEAD.to, 2000))));
    }

    #[test]
    fn damage_that_slips_past_changes_the_bytes_and_no_checksum() {
        let frames = udp(&HEAD, (1000, 2000), b"price", 1500);
        for seed in 1..50 {
            let mut f = frames[0].clone();
            slip_past(&mut f, &mut Stream::new(seed, 0, 0));
            let p = packet(&f);
            let (_, bytes) = read_udp(p.from, p.to, p.payload).expect("a right checksum");
            assert_ne!(bytes, b"price");
        }
    }
}
