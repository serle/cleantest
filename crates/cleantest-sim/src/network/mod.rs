//! The simulated network: the machine's interfaces and their queues, the frames on the wire
//! between two ports, the `AF_XDP` sockets bound to the queues, the dma-bufs bound to them, and
//! the TCP connections between two ends of the machine, and those to other machines.
//! The kernel's side of each call is here; the program's side is `Host`'s own typed code, over
//! `SimKernel`.
//!
//! One lock guards it all, taken last: nothing done under it calls a part, journals or makes a
//! scheduling point, since a scheduled run applies what is due from inside the scheduler.

mod between;
mod datagram;
mod devmem;
mod far;
mod halves;
mod handle;
mod memory;
mod packet;
mod ports;
mod power;
mod program;
mod ring;
mod station;
mod stream;
mod xsk;
mod zcrx;

use core::{fmt, mem, time::Duration};
use std::{
    collections::BTreeMap,
    io,
    string::String,
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    vec::Vec,
};

use worldports::{EthtoolFeature, EthtoolRings, NetdevQueue, QueueBindings, QueueType, TcpDataSplit, Timestamp, WallTime, XdpCaps, XdpFeatures};

pub(crate) use self::{
    between::fresh_name,
    far::Segment,
    packet::slip_past,
    ports::{NetTiming, PortAddress, PortSpec, XskSpec},
    stream::{Dialled, Landing, Sent},
    xsk::Registration,
};
use self::{
    between::{Doorway, Lent},
    datagram::Udp,
    devmem::Binding,
    far::Far,
    memory::Bytes,
    ports::{LOOPBACK, Owner, Port},
    program::Incoming,
    station::Station,
    stream::Tcp,
    xsk::{Socket, Umem},
};
pub use self::{
    halves::{SimXdpRx, SimXdpTx},
    handle::SimNetwork,
    program::{Arrival, PortProgram, Way, XdpPort, XskId},
};
use crate::{
    Process,
    device::PinnedPages,
    fabric::{LinkAddress, LinkEnd, MachineLinks, Parcel, TURN_ROUND},
    os::ring::Stream,
    points::WireFaults,
    sched::{
        core::Events,
        place::{Fired, MachineId},
        run,
    },
};

/// Tells the network's stream from a ring's of the same world.
const STREAM: u64 = 0x006e_6574_776f_726b;
/// The stream that the first port given out is drawn from, so that it moves no other draw.
const PORTS: u32 = 1;

pub(crate) fn errno(e: i32) -> io::Error {
    io::Error::from_raw_os_error(e)
}

/// A world's network.
pub(crate) struct Network {
    state: Mutex<State>,
    links: MachineLinks,
}

impl fmt::Debug for Network {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Network").finish_non_exhaustive()
    }
}

/// What happens at an instant.
enum What {
    /// The card reads a zero-copy frame from the UMEM and puts it on the wire.
    Depart { socket: u32, addr: u64, len: u32 },
    /// The card is done with a copy-mode frame.
    Gone { socket: u32, addr: u64 },
    /// A frame on the loopback reaches its queue.
    Arrive(Incoming),
    /// Nothing, for ever: it keeps the calendar from being empty while the links run free, so that
    /// a call which finds it so has nothing else to ask.
    Links,
    /// The card has read zero-copy send `send` of a TCP socket, which took `bytes` of `buf` from `at`.
    Sent { socket: u32, send: u32, memory: Sent },
    /// The kernel has restarted the queue of zero-copy receive binding `binding`, its ring gone.
    Restarted { binding: u32 },
    /// The kernel's last reference to a closed socket goes.
    Release { socket: u32 },
}

struct Pending {
    at: Timestamp,
    seq: u64,
    what: What,
}

/// What is done once the network's lock is let go.
enum Later {
    /// Gives back what a released UMEM held pinned: the pages are their process's, whose lock is
    /// never taken under this one.
    Unpin(PinnedPages),
    /// Hands over what was sent on the links, where threads run free.
    Links,
}

/// The network's state. `SimKernel`'s rows are its methods, each first applying what is due.
pub(crate) struct State {
    ports: Vec<Port>,
    sockets: BTreeMap<u32, Socket>,
    umems: BTreeMap<u32, Umem>,
    bindings: BTreeMap<u32, Binding>,
    tcp: BTreeMap<u32, Tcp>,
    udp: BTreeMap<u32, Udp>,
    /// The TCP connections to other machines.
    far: Far<Doorway>,
    /// What the programs sent on them without a copy, and may not change yet.
    lent: Vec<Lent>,
    /// The machine's time when the state was last asked.
    now: Timestamp,
    /// What the datagrams meet on their way, and whether one was on it.
    faults: WireFaults,
    met: bool,
    /// The next port to give a socket that asks for none.
    next_port: u16,
    pending: Vec<Pending>,
    /// The last number given: to a socket, a UMEM, a binding or an event.
    made: u64,
    seed: u64,
    stream: Stream,
    memory: Option<Bytes>,
    later: Vec<Later>,
    links: MachineLinks,
    station: Station,
    /// Journal lines of what happened on the wire, written at the next call.
    notes: Vec<(&'static str, String)>,
}

impl Network {
    /// The network of `ports`, which meet `links`, beside the loopback, whose draws start
    /// from `seed`. Its datagrams meet `faults`; with `over_links`, those between two of its own
    /// addresses travel the links.
    pub(crate) fn new(ports: &[PortSpec], faults: WireFaults, seed: u64, links: MachineLinks, over_links: bool) -> Arc<Self> {
        for (at, address) in ports.iter().enumerate().filter_map(|(at, p)| Some((at, p.address?))) {
            links.claim(LinkEnd(at), LinkAddress::Mac(address.mac));
            links.claim(LinkEnd(at), LinkAddress::Ip(address.ip.into()));
        }
        let free = links.runs_free().then_some(Pending {
            at: Timestamp::MAX,
            seq: 0,
            what: What::Links,
        });
        Arc::new(Self {
            links: links.clone(),
            state: Mutex::new(State {
                ports: ports::table(ports),
                sockets: BTreeMap::new(),
                umems: BTreeMap::new(),
                bindings: BTreeMap::new(),
                tcp: BTreeMap::new(),
                udp: BTreeMap::new(),
                far: Far::default(),
                lent: Vec::new(),
                now: Timestamp::ZERO,
                faults,
                met: false,
                next_port: State::first_port(&mut Stream::new(seed ^ STREAM, 0, PORTS)),
                pending: free.into_iter().collect(),
                made: 0,
                seed: seed ^ STREAM,
                stream: Stream::new(seed ^ STREAM, 0, 0),
                memory: None,
                later: Vec::new(),
                links,
                station: Station::new(over_links),
                notes: Vec::new(),
            }),
        })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The state with everything due by `now` applied. The caller read `now` before the call:
    /// nothing may reach the clock under the lock.
    pub(crate) fn at(&self, now: Timestamp) -> MutexGuard<'_, State> {
        let mut s = self.lock();
        s.now = now;
        if s.pending.is_empty() { s } else { self.settled(s, now) }
    }

    /// Hands over what the links brought by `now`, where threads run free, then applies what is
    /// due.
    fn settled<'a>(&'a self, mut s: MutexGuard<'a, State>, now: Timestamp) -> MutexGuard<'a, State> {
        if self.links.runs_free() {
            drop(s);
            self.links.run(now);
            s = self.lock();
        }
        s.settle(now);
        s
    }

    pub(crate) const fn links(&self) -> &MachineLinks {
        &self.links
    }

    /// A frame off a link reaches `queue` of the port at `port` of the table, at `at` and at that
    /// time of day, sent back by programs `returned` times.
    pub(crate) fn take(&self, port: usize, queue: u32, frame: &[u8], returned: u8, at: (Timestamp, WallTime)) {
        let mut s = self.lock();
        let Some(queues) = s.ports.get(port).and_then(|p| u32::try_from(p.queues.len()).ok()) else {
            return;
        };
        if !s.hears(port, frame) {
            return;
        }
        let frame = Incoming {
            port,
            queue: queue % queues.max(1),
            bytes: frame.to_vec(),
            returned,
        };
        s.arrive(at, frame);
    }

    /// Tells the world what happened on the wire since the last call: its journal lines, and
    /// the pins released UMEMs held.
    pub(crate) fn tell(&self, process: &Process) {
        let (notes, later) = {
            let mut s = self.lock();
            (mem::take(&mut s.notes), mem::take(&mut s.later))
        };
        for l in later {
            match l {
                Later::Unpin(pages) => drop(pages),
                Later::Links if self.links.runs_free() => self.links.run(process.machine.clock.now_unobserved()),
                Later::Links => {}
            }
        }
        for (what, line) in notes {
            process.journal.record_text("net", what, line);
        }
    }

    /// `[addr, addr + len)` no longer holds what it did: a card that still has it writes pages
    /// the program cannot see.
    pub(crate) fn unmapped(&self, addr: usize, len: usize) {
        for u in self.lock().umems.values_mut() {
            u.unmapped(addr, len);
        }
    }

    /// What the world's end says of faults declared for datagrams when none was sent.
    pub(crate) fn faults_unmet(&self) -> Option<String> {
        let s = self.lock();
        (s.faults.any() && !s.met).then(|| String::from("world.faults.net.datagram: no datagram was sent to a bound socket, so none could be lost or overtaken; remove it"))
    }

    /// The network's events for a scheduled run of seed `run`, its draws started again from
    /// that seed.
    pub(crate) fn events(self: &Arc<Self>, run: u64) -> Wire {
        let mut s = self.lock();
        s.draws_from(run);
        s.pending.retain(|p| !matches!(p.what, What::Links));
        drop(s);
        Wire(Arc::clone(self))
    }
}

/// A network's pending instants, as a scheduled run's events.
pub(crate) struct Wire(Arc<Network>);

impl Events for Wire {
    fn next(&self) -> Option<u64> {
        let s = self.0.lock();
        s.pending.iter().map(|p| p.at).chain(s.far_deadline()).min().map(|at| at.as_nanos())
    }
    fn fire(&mut self, now: u64) -> Fired {
        Fired::on(MachineId::NONE, self.0.lock().settle(Timestamp::from_nanos(now)))
    }
}

impl State {
    /// Starts its draws again, for `seed`, and the ports it gives out.
    fn draws_from(&mut self, seed: u64) {
        self.stream = Stream::new(self.seed, seed, 0);
        self.next_port = Self::first_port(&mut Stream::new(self.seed, seed, PORTS));
    }

    /// The next number: of a socket, a UMEM or a binding, never 0.
    fn number(&mut self) -> u32 {
        self.made += 1;
        u32::try_from(self.made).unwrap_or(u32::MAX)
    }

    fn pend(&mut self, at: Timestamp, what: What) {
        self.made += 1;
        self.pending.push(Pending { at, seq: self.made, what });
    }

    fn note(&mut self, what: &'static str, line: String) {
        self.notes.push((what, line));
    }

    /// Applies everything due by `now`, in order of instant; how many that was.
    fn settle(&mut self, now: Timestamp) -> u64 {
        let mut n = self.far_settled(now);
        while let Some(k) = (0..self.pending.len())
            .filter(|k| self.pending[*k].at <= now)
            .min_by_key(|k| (self.pending[*k].at, self.pending[*k].seq))
        {
            let due = self.pending.swap_remove(k);
            n += 1;
            match due.what {
                What::Depart { socket, addr, len } => self.depart(due.at, socket, addr, len),
                What::Gone { socket, addr } => self.complete(socket, addr),
                What::Arrive(frame) => self.arrive((due.at, WallTime::EPOCH), frame),
                What::Links => {}
                What::Sent { socket, send, memory } => self.tcp_send_done(socket, send, Some(&memory)),
                What::Restarted { binding } => self.devmem_unbound(binding),
                What::Release { socket } => self.released(socket),
            }
        }
        n
    }

    /// The port of interface `ifindex`: `ENODEV` for none.
    fn port(&self, ifindex: u32) -> io::Result<usize> {
        let at = (ifindex as usize).wrapping_sub(1);
        if at < self.ports.len() { Ok(at) } else { Err(errno(libc::ENODEV)) }
    }

    fn port_named(&self, name: &str) -> io::Result<usize> {
        self.ports.iter().position(|p| p.spec.name == name).ok_or_else(|| errno(libc::ENODEV))
    }

    /// `if_nametoindex(3)`.
    pub(crate) fn index_of(&self, name: &str) -> io::Result<u32> {
        self.port_named(name).map(ports::ifindex)
    }

    /// `NETDEV_CMD_QUEUE_GET` of one queue: `EINVAL` past the interface's count.
    pub(crate) fn queue_bindings(&self, ifindex: u32, queue: u32, kind: QueueType) -> io::Result<QueueBindings> {
        let port = &self.ports[self.port(ifindex)?];
        port.queues.get(queue as usize).map(|q| q.bindings(kind)).ok_or_else(|| errno(libc::EINVAL))
    }

    /// `NETDEV_CMD_QUEUE_GET` of every queue: the receive queues, then the transmit ones.
    pub(crate) fn queues(&self, ifindex: u32) -> io::Result<Vec<NetdevQueue>> {
        let port = &self.ports[self.port(ifindex)?];
        let of = |kind| (0..).zip(&port.queues).map(move |(id, q)| NetdevQueue::new(id, kind, None, q.bindings(kind)));
        Ok(of(QueueType::Rx).chain(of(QueueType::Tx)).collect())
    }

    /// `NETDEV_CMD_DEV_GET`: the loopback runs no XDP program of a driver's.
    pub(crate) fn xdp_caps(&self, ifindex: u32) -> io::Result<XdpCaps> {
        let port = self.port(ifindex)?;
        let mut caps = XdpCaps::default();
        if port != LOOPBACK {
            caps.actions = XdpFeatures::BASIC | XdpFeatures::REDIRECT;
            if self.ports[port].spec.zero_copy {
                caps.actions = caps.actions | XdpFeatures::XSK_ZEROCOPY;
            }
        }
        Ok(caps)
    }

    /// `ETHTOOL_MSG_RINGS_GET`: `EOPNOTSUPP` for the loopback, which has no rings.
    pub(crate) fn rings(&self, name: &str) -> io::Result<EthtoolRings> {
        let port = self.port_named(name)?;
        if port == LOOPBACK {
            return Err(errno(libc::EOPNOTSUPP));
        }
        let mut rings = EthtoolRings::default();
        if self.ports[port].spec.devmem {
            rings.tcp_data_split = TcpDataSplit::Enabled;
        }
        Ok(rings)
    }

    /// `ETHTOOL_MSG_FEATURES_GET`: the loopback's, or `None` for a card's port, whose offloads
    /// are not modelled.
    pub(crate) fn features(&self, name: &str) -> io::Result<Option<Vec<EthtoolFeature>>> {
        let on = |name: &str| {
            let mut f = EthtoolFeature::default();
            (f.name, f.active, f.fixed) = (name.into(), true, true);
            f
        };
        Ok((self.port_named(name)? == LOOPBACK).then(|| ["loopback", "netns-local", "tx-lockless"].map(on).into()))
    }

    /// Brings `name` up or down.
    fn set_up(&mut self, name: &str, up: bool) -> io::Result<()> {
        let port = self.port_named(name)?;
        self.ports[port].up = up;
        Ok(())
    }

    /// Ends the other program's hold of `name`'s queue; whether there was one.
    fn end_other(&mut self, name: &str, queue: u32) -> io::Result<bool> {
        let port = self.port_named(name)?;
        let q = self.ports[port].queues.get_mut(queue as usize).ok_or_else(|| errno(libc::EINVAL))?;
        let was = matches!(q.owner, Owner::Other);
        if was {
            q.owner = Owner::Nobody;
        }
        Ok(was)
    }

    /// When a frame sent at `now` on `port`'s `queue` arrives: after its latency, and never
    /// before the one sent there before it.
    fn arrival(&mut self, now: Timestamp, port: usize, queue: u32) -> Timestamp {
        let latency = if run::scheduled() { self.ports[port].spec.latency.draw(&mut self.stream) } else { Duration::ZERO };
        let at = later(now, latency);
        let q = &mut self.ports[port].queues[queue as usize];
        q.last_arrival = q.last_arrival.max(at);
        q.last_arrival
    }

    /// When the card is done with an `AF_XDP` frame sent at `now`: within `most`, and never before
    /// the one sent there before it.
    fn departure(&mut self, now: Timestamp, port: usize, queue: u32, most: Duration) -> Timestamp {
        let wait = if run::scheduled() { self.stream.up_to(most) } else { Duration::ZERO };
        let q = &mut self.ports[port].queues[queue as usize];
        q.last_departure = q.last_departure.max(later(now, wait));
        q.last_departure
    }

    /// Puts a frame of `port`'s `queue` on the wire, and answers when the last of it has left.
    fn transmit(&mut self, now: Timestamp, frame: Incoming) -> Timestamp {
        if frame.port == LOOPBACK {
            let at = self.arrival(now, frame.port, frame.queue);
            let least = if frame.returned > 1 { TURN_ROUND } else { Duration::ZERO };
            self.pend(at.max(later(now, least)), What::Arrive(frame));
            return now;
        }
        // Bytes that hold no Ethernet header go nowhere: no card sends them.
        let Ok(mut parcel) = Parcel::frame(frame.bytes) else { return now };
        parcel.returned = frame.returned;
        self.later.push(Later::Links);
        self.links.send(station::end_of(frame.port), parcel.on_queue(frame.queue), now)
    }
}

/// The instant `d` after `t`, the latest instant when past it.
fn later(t: Timestamp, d: Duration) -> Timestamp {
    t.checked_add(d).unwrap_or(Timestamp::MAX)
}
