//! What travels on a link: the [`Parcel`], its addresses, and what is read out of a frame's bytes.

use core::{any::Any, fmt, net::IpAddr};
use std::{sync::Arc, vec::Vec};

/// The bytes of an Ethernet header: two addresses and a type.
const ETHERNET: usize = 14;
/// What a frame takes on the wire beside its bytes: the preamble, the checksum and the gap.
const AROUND: usize = 24;
/// The shortest frame a wire carries, its checksum left out.
const SHORTEST: usize = 60;

/// The protocol of [`Body::Frame`], as [`Engine::SPEAKS`](crate::device::Engine::SPEAKS) names it.
pub const ETHERNET_FRAMES: &str = "ethernet";

/// An address a link knows one of its ends by.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum LinkAddress {
    /// An Ethernet address.
    Mac([u8; 6]),
    /// An IP address.
    Ip(IpAddr),
}

impl LinkAddress {
    /// Returns whether it names a group of ends, or all of them.
    #[must_use]
    pub const fn is_group(&self) -> bool {
        match self {
            Self::Mac(mac) => mac[0] & 1 != 0,
            Self::Ip(ip) => ip.is_multicast(),
        }
    }
}

impl fmt::Display for LinkAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Mac([a, b, c, d, e, g]) => write!(f, "{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{g:02x}"),
            Self::Ip(ip) => fmt::Display::fmt(ip, f),
        }
    }
}

impl fmt::Debug for LinkAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// Whose a message is: where it comes from, where it goes, and the flow it keeps its place in.
#[derive(Clone, Copy, Debug)]
pub struct Route {
    /// The sender's address.
    pub from: LinkAddress,
    /// The address it is for.
    pub to: LinkAddress,
    /// Parcels of one flow arrive in the order they were sent.
    pub flow: u64,
}

/// How large a message is, its protocol's headers counted.
#[derive(Clone, Copy, Debug)]
pub struct Size {
    /// The bytes it takes on the wire, which the link's rate and queue count.
    pub wire_len: u32,
    /// The largest packet of it, which the link's MTU bounds.
    pub unit: u32,
}

/// What travels on a link: an Ethernet frame, or one message of a protocol.
///
/// Nobody looks into a message's packets. It may be a *train*, some packets of one flow sent back
/// to back: the link loses, delays and repeats it whole.
#[non_exhaustive]
#[derive(Clone, Debug)]
pub struct Parcel {
    /// The sender's address. A switch learns from it which end has it.
    pub from: LinkAddress,
    /// The address it is for.
    pub to: LinkAddress,
    /// Parcels of one flow arrive in the order they were sent.
    pub flow: u64,
    /// The bytes it takes on the wire.
    pub wire_len: u32,
    /// The largest packet of it, as the MTU counts one.
    pub unit: u32,
    /// What it carries.
    pub body: Body,
    /// The queue a port sent it from, and the one a port takes it in on.
    pub(crate) queue: u32,
    /// How many times a program on a port sent it back where it came from.
    pub(crate) returned: u8,
}

/// What a [`Parcel`] carries: shared, since a link may deliver one parcel several times.
#[non_exhaustive]
#[derive(Clone)]
pub enum Body {
    /// An Ethernet frame, from its header on, without its checksum.
    Frame(Arc<[u8]>),
    /// A message of a protocol, which only the engines that speak it take.
    Message {
        /// The protocol's name, as the engines' `SPEAKS` has it.
        protocol: &'static str,
        /// The message, as its engine knows it.
        value: Arc<dyn Any + Send + Sync>,
    },
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Frame(bytes) => write!(f, "Frame({} bytes)", bytes.len()),
            Self::Message { protocol, .. } => write!(f, "Message({protocol})"),
        }
    }
}

/// Bytes too short for an Ethernet header.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("{0} bytes hold no Ethernet header, which takes 14")]
pub struct NotAFrame(pub usize);

impl Parcel {
    /// Makes a parcel of an Ethernet frame, its addresses and its flow read out of its own bytes.
    ///
    /// # Errors
    ///
    /// [`NotAFrame`] for bytes that hold no Ethernet header.
    pub fn frame(bytes: impl Into<Arc<[u8]>>) -> Result<Self, NotAFrame> {
        let bytes: Arc<[u8]> = bytes.into();
        let Some(head) = bytes.first_chunk::<ETHERNET>() else { return Err(NotAFrame(bytes.len())) };
        let [a, b, c, d, e, f, g, h, i, j, k, l, ..] = *head;
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        Ok(Self {
            from: LinkAddress::Mac([g, h, i, j, k, l]),
            to: LinkAddress::Mac([a, b, c, d, e, f]),
            flow: flow_of(&bytes),
            wire_len: count(bytes.len().max(SHORTEST) + AROUND),
            unit: count(bytes.len() - ETHERNET),
            body: Body::Frame(bytes),
            queue: 0,
            returned: 0,
        })
    }

    /// Makes a parcel of a message of `protocol`.
    #[must_use]
    pub fn message<T: Any + Send + Sync>(protocol: &'static str, route: Route, size: Size, value: T) -> Self {
        Self {
            from: route.from,
            to: route.to,
            flow: route.flow,
            wire_len: size.wire_len,
            unit: size.unit,
            body: Body::Message { protocol, value: Arc::new(value) },
            queue: 0,
            returned: 0,
        }
    }

    /// Returns the protocol it is of.
    #[must_use]
    pub const fn protocol(&self) -> &'static str {
        match &self.body {
            Body::Frame(_) => ETHERNET_FRAMES,
            Body::Message { protocol, .. } => protocol,
        }
    }

    /// Returns the message it carries, if that is a `T`.
    #[must_use]
    pub fn value<T: Any>(&self) -> Option<&T> {
        match &self.body {
            Body::Frame(_) => None,
            Body::Message { value, .. } => value.downcast_ref(),
        }
    }

    /// The same frame, sent from and for `queue` of a port. What a program puts on one queue stays
    /// in order, whatever is in it.
    pub(crate) const fn on_queue(mut self, queue: u32) -> Self {
        self.queue = queue;
        self.flow = queue as u64;
        self
    }
}

/// The flow of a frame: its two Ethernet addresses, and its two IPv4 addresses, protocol and ports
/// where it has them. The fragments of a datagram are of the two addresses' flow, since only the
/// first has the ports.
fn flow_of(frame: &[u8]) -> u64 {
    let mut seen: Vec<u8> = frame[..12].to_vec();
    let ip = &frame[ETHERNET..];
    if frame[12..ETHERNET] == [0x08, 0x00] && ip.len() >= 20 && ip[0] >> 4 == 4 {
        seen.extend(&ip[9..10]);
        seen.extend(&ip[12..20]);
        let head = usize::from(ip[0] & 15) * 4;
        let whole = [ip[6] & 0x3f, ip[7]] == [0, 0];
        if whole && matches!(ip[9], 6 | 17) {
            seen.extend(ip.get(head..head + 4).unwrap_or_default());
        }
    }
    seen.iter().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3))
}

#[cfg(test)]
mod tests {
    use std::vec::Vec;

    use super::{LinkAddress, NotAFrame, Parcel};

    fn udp(ports: [u8; 4], fragment: [u8; 2]) -> Vec<u8> {
        let mut f = std::vec![0; 12];
        (f[0], f[6]) = (2, 4);
        f.extend([0x08, 0x00, 0x45, 0, 0, 32, 0, 1, fragment[0], fragment[1], 64, 17, 0, 0, 10, 0, 0, 1, 10, 0, 0, 2]);
        f.extend(ports);
        f.extend([0; 8]);
        f
    }

    #[test]
    fn a_frame_says_its_own_addresses_and_flow() {
        let p = Parcel::frame(udp([1, 2, 3, 4], [0, 0])).expect("a frame");
        assert_eq!((p.to, p.from), (LinkAddress::Mac([2, 0, 0, 0, 0, 0]), LinkAddress::Mac([4, 0, 0, 0, 0, 0])));
        assert_eq!((p.unit, p.wire_len), (32, 84), "the shortest frame takes 84 bytes of the wire");
        let flow = |ports, fragment| Parcel::frame(udp(ports, fragment)).expect("a frame").flow;
        assert_ne!(flow([1, 2, 3, 4], [0, 0]), flow([1, 2, 3, 5], [0, 0]));
        assert_eq!(flow([1, 2, 3, 4], [0x20, 0]), flow([9, 9, 9, 9], [0, 10]), "two fragments of one datagram");
    }

    #[test]
    fn thirteen_bytes_are_no_frame() {
        assert_eq!(Parcel::frame([0; 13]).expect_err("too short"), NotAFrame(13));
    }
}
