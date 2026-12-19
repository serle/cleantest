//! The program on a port: what a simulated library attaches to decide the way of each frame that
//! arrives there, and the frames it lets through to the kernel's stack.

use core::{fmt, mem};
use std::{
    boxed::Box,
    collections::{BTreeMap, VecDeque},
    io,
    os::fd::BorrowedFd,
    vec::Vec,
};

use worldports::{Timestamp, WallTime, XdpCaps};

use super::{
    SimNetwork, State, errno,
    ports::{self, ifindex},
    xsk::Socket,
};
use crate::device::ProcessId;

/// The most frames a port's stack keeps for the test: an older one goes for a newer.
const KEPT: usize = 1024;

/// An open `AF_XDP` socket of the world, as a map of sockets holds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct XskId(u32);

/// What becomes of a frame: a [`PortProgram`]'s answer, and nothing else decides it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Way {
    /// On to the kernel's stack.
    Stack,
    /// Nowhere.
    Lost,
    /// Out of the port it came in by, to the other end of its cable.
    Back,
    /// To this socket; nowhere when it is not open, or not bound to the queue the frame is on.
    Socket(XskId),
}

/// A frame that arrived at a port.
pub struct Arrival<'a> {
    /// The frame, from its Ethernet header on. A program may change it, and its length.
    pub bytes: &'a mut Vec<u8>,
    /// The interface it arrived on.
    pub ifindex: u32,
    /// The receive queue it is on.
    pub queue: u32,
    sockets: &'a BTreeMap<u32, Socket>,
}

impl fmt::Debug for Arrival<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut f = f.debug_struct("Arrival");
        f.field("len", &self.bytes.len()).field("ifindex", &self.ifindex).field("queue", &self.queue).finish_non_exhaustive()
    }
}

impl Arrival<'_> {
    /// Whether `socket` is open still: the kernel takes a closed one out of every map.
    #[must_use]
    pub fn is_open(&self, socket: XskId) -> bool {
        self.sockets.get(&socket.0).is_some_and(Socket::is_open)
    }
}

/// A program on a port, asked about each frame that arrives there.
///
/// It is asked under the network's lock: it makes no call of the world.
pub trait PortProgram: Send {
    /// What becomes of `frame`.
    fn decide(&mut self, frame: &mut Arrival<'_>) -> Way;
}

/// What is on a port.
pub(crate) enum Program {
    None,
    /// The test hands queues to sockets itself ([`SimNetwork::steer`]).
    Steered,
    /// A library's, with the number it gave, and the process that attached it.
    Attached(u32, ProcessId, Box<dyn PortProgram>),
}

/// What an interface has of XDP.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct XdpPort {
    /// The number of the program on it, if a library attached one.
    pub program: Option<u32>,
    /// The program is the driver's to run; on the loopback, which has no driver, the kernel's.
    pub native: bool,
    /// What its driver serves.
    pub caps: XdpCaps,
}

impl SimNetwork<'_> {
    /// Puts `program`, numbered `id`, on the interface `ifindex`: from here it alone decides what
    /// becomes of the frames that arrive there, until it is taken off or the process that put it
    /// there ends, as the kernel takes a link off with its last descriptor.
    ///
    /// # Errors
    ///
    /// `ENODEV` for no such interface, `EBUSY` while it has a program, or a dma-buf is
    /// bound to a queue of it.
    pub fn attach(&self, ifindex: u32, id: u32, program: Box<dyn PortProgram>) -> io::Result<()> {
        let mut net = self.kernel().network();
        let at = net.port(ifindex)?;
        if !matches!(net.ports[at].program, Program::None) {
            return Err(errno(libc::EBUSY));
        }
        if net.ports[at].queues.iter().any(|q| q.dmabuf.is_some()) {
            return Err(errno(libc::EBUSY));
        }
        net.ports[at].program = Program::Attached(id, self.kernel().process().id(), program);
        Ok(())
    }

    /// Takes the program numbered `id` off the interface `ifindex`; whether it was there.
    pub fn detach(&self, ifindex: u32, id: u32) -> bool {
        let mut net = self.kernel().network();
        let Ok(at) = net.port(ifindex) else { return false };
        let there = matches!(net.ports[at].program, Program::Attached(n, ..) if n == id);
        let was = if there { mem::replace(&mut net.ports[at].program, Program::None) } else { Program::None };
        // What the program holds goes outside the lock.
        drop(net);
        drop(was);
        there
    }

    /// What the interface `ifindex` has of XDP.
    ///
    /// # Errors
    ///
    /// `ENODEV` for no such interface.
    pub fn xdp(&self, ifindex: u32) -> io::Result<XdpPort> {
        let net = self.kernel().network();
        let at = net.port(ifindex)?;
        let program = match net.ports[at].program {
            Program::Attached(id, ..) => Some(id),
            _ => None,
        };
        Ok(XdpPort {
            program,
            native: at != ports::LOOPBACK,
            caps: net.xdp_caps(ifindex)?,
        })
    }

    /// The `AF_XDP` socket `fd` is.
    ///
    /// # Errors
    ///
    /// `ENOTSOCK` for a descriptor that is none, `EOPNOTSUPP` for one that is not bound.
    pub fn xsk(&self, fd: BorrowedFd<'_>) -> io::Result<XskId> {
        let kernel = self.kernel();
        let socket = kernel.xsk_of(fd).ok_or_else(|| errno(libc::ENOTSOCK))?;
        let bound = kernel.network().sockets.get(&socket).is_some_and(Socket::is_bound);
        if bound { Ok(XskId(socket)) } else { Err(errno(libc::EOPNOTSUPP)) }
    }

    /// Whether `socket` is open still.
    #[must_use]
    pub fn is_open(&self, socket: XskId) -> bool {
        self.kernel().network().sockets.get(&socket.0).is_some_and(Socket::is_open)
    }

    /// A frame arrives at `queue` of the interface `name` now, as one off its cable does; one
    /// that is down loses it.
    ///
    /// # Errors
    ///
    /// `ENODEV` for no such interface, `InvalidInput` for a queue past its count.
    pub fn put(&self, name: &str, queue: u32, frame: &[u8]) -> io::Result<()> {
        let kernel = self.kernel();
        let now = kernel.process().machine.clock.now_unobserved();
        let mut net = kernel.network();
        let port = net.port_named(name)?;
        if queue as usize >= net.ports[port].queues.len() {
            return Err(errno(libc::EINVAL));
        }
        net.arrive(
            (now, kernel.process().machine.clock.wall_at(now)),
            Incoming {
                port,
                queue,
                bytes: frame.to_vec(),
                returned: 0,
            },
        );
        Ok(())
    }

    /// Takes the frames that the interface `name` gave to the kernel's stack, oldest first: what
    /// a packet socket on it would have read. The last 1024 are kept.
    ///
    /// # Errors
    ///
    /// `ENODEV` for no such interface.
    pub fn taken_by_stack(&self, name: &str) -> io::Result<Vec<Vec<u8>>> {
        let mut net = self.kernel().network();
        let port = net.port_named(name)?;
        Ok(mem::take(&mut net.ports[port].stack).into())
    }
}

/// One frame, at a port it reached or leaves by.
pub(super) struct Incoming {
    pub(super) port: usize,
    pub(super) queue: u32,
    pub(super) bytes: Vec<u8>,
    /// How many times a program sent it back where it came from.
    pub(super) returned: u8,
}

impl State {
    /// Takes the programs `process` attached off their interfaces. What they hold is the caller's
    /// to let go of, outside the lock.
    #[must_use]
    pub(crate) fn leave(&mut self, process: ProcessId) -> Vec<Program> {
        let theirs = self.ports.iter_mut().filter(|p| matches!(p.program, Program::Attached(_, of, _) if of == process));
        theirs.map(|p| mem::replace(&mut p.program, Program::None)).collect()
    }
    /// A frame reaches a port at an instant and a time of day, and goes where the port's program
    /// says.
    pub(super) fn arrive(&mut self, at: (Timestamp, WallTime), mut frame: Incoming) {
        let (port, queue) = (frame.port, frame.queue);
        if !self.ports[port].up {
            return;
        }
        let Some(steered) = self.ports[port].queues.get(queue as usize).map(|q| q.steered) else {
            return;
        };
        let way = match &mut self.ports[port].program {
            Program::None => Way::Stack,
            Program::Steered => steered.map_or(Way::Stack, |n| Way::Socket(XskId(n))),
            Program::Attached(.., program) => program.decide(&mut Arrival {
                bytes: &mut frame.bytes,
                ifindex: ifindex(port),
                queue,
                sockets: &self.sockets,
            }),
        };
        match way {
            Way::Lost => {}
            Way::Stack => {
                self.stack_in(port, &frame.bytes, at);
                let stack = &mut self.ports[port].stack;
                if stack.len() == KEPT {
                    stack.pop_front();
                }
                stack.push_back(frame.bytes);
            }
            Way::Socket(XskId(socket)) => {
                if self.sockets.get(&socket).is_some_and(|s| s.is_on(port, queue)) {
                    self.deliver(socket, &frame.bytes);
                }
            }
            Way::Back => {
                let returned = frame.returned.saturating_add(1);
                self.transmit(at.0, Incoming { returned, ..frame });
            }
        }
    }
}

/// The frames a port's stack was given.
pub(super) type Stack = VecDeque<Vec<u8>>;
