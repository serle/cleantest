//! The machine's interfaces: what each port is declared to be, and who holds each of its queues.

use core::{iter, net::Ipv4Addr, time::Duration};
use std::{io, string::String, vec::Vec};

use worldports::{QueueBindings, QueueType, Timestamp};

use super::{
    errno,
    program::{Program, Stack},
};
use crate::os::ring::Span;

const fn us(n: u64) -> Duration {
    Duration::from_micros(n)
}

/// The times a port takes where its declaration gives none.
#[derive(Clone, Copy, Debug)]
pub(crate) struct NetTiming {
    /// From a frame's send to its arrival at the other end.
    pub(crate) latency: Span,
    /// From a socket's last close to the kernel's release of its queue.
    pub(crate) release: Span,
}

impl NetTiming {
    /// The adversarial rules: wide ranges, and a release that outlives the close.
    pub(crate) const ADVERSARIAL: Self = Self {
        latency: Span { least: us(1), most: us(50) },
        release: Span { least: us(0), most: us(2000) },
    };
    /// One latency, and a release at the close.
    pub(crate) const MEASURED: Self = Self {
        latency: Span::exactly(us(5)),
        release: Span::exactly(us(0)),
    };
}

/// What the world does to an `AF_XDP` socket closed on a port.
#[derive(Clone, Copy, Debug)]
pub(crate) struct XskSpec {
    pub(crate) release: Span,
    /// The delay is declared, so it holds outside a scheduled run too.
    pub(crate) release_declared: bool,
    /// Another descriptor holds each socket, until the test releases it.
    pub(crate) extra_ref: bool,
    /// Another program binds the queue as soon as it is free.
    pub(crate) rebind_by_other: bool,
}

/// The kernel's end of a port: one IPv4 address, and the Ethernet address it answers for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PortAddress {
    pub(crate) ip: Ipv4Addr,
    /// How many of its bits its network's addresses share.
    pub(crate) prefix: u8,
    pub(crate) mac: [u8; 6],
}

/// One declared port of a card.
#[derive(Clone, Debug)]
pub(crate) struct PortSpec {
    pub(crate) name: String,
    pub(crate) address: Option<PortAddress>,
    /// The port at the other end of its cable, where the port declares it.
    pub(crate) link: Option<String>,
    pub(crate) queues: u32,
    pub(crate) latency: Span,
    /// The card receives into a UMEM and sends from it.
    pub(crate) zero_copy: bool,
    /// The card splits headers and restarts a queue over a dma-buf.
    pub(crate) devmem: bool,
    pub(crate) xsk: XskSpec,
}

/// Who holds a queue's `AF_XDP` place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Owner {
    Nobody,
    /// The world's socket of this number, open or closed and not yet released.
    Socket(u32),
    /// Another program's socket.
    Other,
}

/// One queue pair.
pub(super) struct Queue {
    pub(super) owner: Owner,
    /// The socket the port's XDP program hands the queue's frames to.
    pub(super) steered: Option<u32>,
    /// The dma-buf binding the receive queue fills.
    pub(super) dmabuf: Option<u32>,
    /// Whether that binding is a ring's zero-copy receive area.
    pub(super) ring: bool,
    /// When the last frame sent from the queue arrives, on the loopback, or the last dma-buf send
    /// is done.
    pub(super) last_arrival: Timestamp,
    /// When the card is done with the last `AF_XDP` frame sent from it.
    pub(super) last_departure: Timestamp,
}

impl Queue {
    const fn new() -> Self {
        Self {
            owner: Owner::Nobody,
            steered: None,
            dmabuf: None,
            ring: false,
            last_arrival: Timestamp::ZERO,
            last_departure: Timestamp::ZERO,
        }
    }
    /// What `NETDEV_CMD_QUEUE_GET` reports: a pool on both of the pair's queues, a dma-buf on
    /// the receive one.
    pub(super) fn bindings(&self, kind: QueueType) -> QueueBindings {
        let dmabuf = if kind == QueueType::Rx { self.dmabuf } else { None };
        QueueBindings::new(self.owner != Owner::Nobody, dmabuf.filter(|_| !self.ring), dmabuf.is_some() && self.ring)
    }
    /// What a bind of other memory needs of the queue: `EEXIST` beside a binding or an XDP
    /// `program`, `EBUSY` beside an `AF_XDP` pool.
    pub(super) fn unbound(&self, program: &Program) -> io::Result<()> {
        if self.dmabuf.is_some() || !matches!(program, Program::None) {
            return Err(errno(libc::EEXIST));
        }
        if self.owner != Owner::Nobody {
            return Err(errno(libc::EBUSY));
        }
        Ok(())
    }
}

/// Where the loopback is in the table.
pub(super) const LOOPBACK: usize = 0;

/// One interface.
pub(super) struct Port {
    pub(super) spec: PortSpec,
    pub(super) up: bool,
    pub(super) queues: Vec<Queue>,
    /// The program its frames are given to: a zero-copy socket moves no frame before there is one.
    pub(super) program: Program,
    /// The frames that went to the kernel's stack.
    pub(super) stack: Stack,
}

/// The interface index of the port at `at` in the table: the loopback's is 1.
pub(super) fn ifindex(at: usize) -> u32 {
    u32::try_from(at).map_or(u32::MAX, |n| n.saturating_add(1))
}

/// The interface table: the loopback, then `ports` in their declared order.
pub(super) fn table(ports: &[PortSpec]) -> Vec<Port> {
    let timing = NetTiming::MEASURED;
    let lo = PortSpec {
        name: String::from("lo"),
        address: None,
        link: None,
        queues: 1,
        latency: timing.latency,
        zero_copy: false,
        devmem: false,
        xsk: XskSpec {
            release: timing.release,
            release_declared: false,
            extra_ref: false,
            rebind_by_other: false,
        },
    };
    iter::once(lo)
        .chain(ports.iter().cloned())
        .map(|spec| Port {
            up: true,
            queues: (0..spec.queues).map(|_| Queue::new()).collect(),
            program: Program::None,
            stack: Stack::new(),
            spec,
        })
        .collect()
}
