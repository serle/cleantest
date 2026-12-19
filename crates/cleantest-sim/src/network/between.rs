//! The machine's TCP connections to other machines: [`far`](super::far)'s store joined to the real
//! sockets under the programs' descriptors, to the links and to the table of sockets.
//!
//! ```text
//!   a program's descriptor ══ Unix pair ══ HalfSocket ─▶ Far ─▶ Way ─▶ a `tcp` parcel on the link
//!   a listening one ◀── Doorway, a connect to its Unix name ── Far ◀── take_segment
//! ```

use core::sync::atomic::{AtomicU32, Ordering};
use std::{
    format, io,
    net::{IpAddr, Ipv4Addr, Shutdown as How, SocketAddr, SocketAddrV4},
    os::fd::{AsFd as _, BorrowedFd, OwnedFd},
    process,
    vec::Vec,
};

use worldports::{NetAddr, Shutdown, SockOpt, SocketDomain, SocketKind, Timestamp};
use worldports_host::{Kernel as _, Linux};

use super::{
    Network, State, errno,
    far::{CallError, ConnId, Door, Far, Got, Half, Line, Pair, Put, Segment, TRAIN, Told, What},
    ports::Port,
    station,
    stream::{Role, Sent, Waiting, answers},
};
use crate::{
    fabric::{LinkAddress, MachineLinks, Parcel, Route, Size},
    os::ring::Stream,
    sched::run,
};
use cleantest_process::kernel as raw;

/// The protocol of a segment's parcel.
const PROTOCOL: &str = "tcp";
/// The headers of IP and of TCP with its timestamps, which the MTU counts.
const HEADERS: usize = 52;
/// What a packet takes on the wire beside its bytes: its headers, the frame around them and the gap
/// after it.
const AROUND: usize = 90;

/// Numbers the abstract Unix names of this process.
static NAMES: AtomicU32 = AtomicU32::new(0);

/// An abstract Unix name that nobody has, for a listener under a TCP socket.
pub(crate) fn fresh_name() -> Vec<u8> {
    let n = NAMES.fetch_add(1, Ordering::Relaxed);
    format!("cleantest-tcp-{}-{n}", process::id()).into_bytes()
}

/// The network's end of the pair under a program's socket.
pub(super) enum HalfSocket {
    /// The program's own socket, of which no pair is made while it dials: a dial that fails leaves
    /// it as it was, to dial anew.
    Alone(OwnedFd),
    Paired(OwnedFd),
    /// No pair could be made.
    Lost,
}

impl HalfSocket {
    fn paired(&mut self) -> Option<BorrowedFd<'_>> {
        if let Self::Alone(program) = self {
            *self = paired_with(program.as_fd()).map_or(Self::Lost, Self::Paired);
        }
        if let Self::Paired(half) = self { Some(OwnedFd::as_fd(half)) } else { None }
    }
}

/// Connects `program` to a listener that lives for this call only; returns the other end.
fn paired_with(program: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    let listener = raw::socket(SocketDomain::Unix, SocketKind::Stream)?;
    let name = NetAddr::UnixAbstract(fresh_name());
    raw::bind(listener.as_fd(), &name)?;
    raw::listen(listener.as_fd(), 1)?;
    raw::connect(program, &name)?;
    raw::accept4(listener.as_fd()).map(|(half, _)| half)
}

impl Half for HalfSocket {
    fn put(&mut self, bytes: &[u8]) -> Put {
        let Some(half) = self.paired() else { return Put::Broken };
        match Linux.sendto(half, bytes, None) {
            Ok(n) => Put::Taken(n),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Put::Taken(0),
            Err(_) => Put::Broken,
        }
    }

    fn get(&mut self, into: &mut [u8]) -> Got {
        let Some(half) = self.paired() else { return Got::Broken };
        if into.is_empty() {
            return Got::Nothing;
        }
        match Linux.recvfrom(half, into) {
            Ok((0, _)) => Got::End,
            Ok((n, _)) => Got::Bytes(n),
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => Got::Nothing,
            Err(_) => Got::Broken,
        }
    }

    fn waiting(&mut self) -> usize {
        let Self::Paired(half) = self else { return 0 };
        raw::waiting(half.as_fd()).unwrap_or(0)
    }

    fn broken(&mut self) -> bool {
        match self {
            Self::Alone(_) => false,
            Self::Paired(half) => {
                let mut error = [0; 4];
                let asked = Linux.getsockopt(half.as_fd(), libc::SOL_SOCKET, libc::SO_ERROR, &mut error);
                asked.is_err() || error != [0; 4]
            }
            Self::Lost => true,
        }
    }

    fn shut_writing(&mut self) {
        if let Self::Paired(half) = self {
            let _ = Linux.shutdown(half.as_fd(), Shutdown::Write);
        }
    }

    fn shut(&mut self) {
        if let Self::Paired(half) = self {
            let _ = Linux.shutdown(half.as_fd(), Shutdown::Both);
        }
    }
}

/// The way into a listening socket's queue: the abstract name its Unix listener has.
pub(super) struct Doorway(Vec<u8>);

impl Door for Doorway {
    type Half = HalfSocket;

    fn admit(&mut self) -> Option<HalfSocket> {
        let half = raw::socket(SocketDomain::Unix, SocketKind::Stream).ok()?;
        // It never waits: the socket is non-blocking, and a full queue refuses.
        raw::connect(half.as_fd(), &NetAddr::UnixAbstract(self.0.clone())).ok()?;
        Some(HalfSocket::Paired(half))
    }
}

/// The machine's links, as the store sees them.
struct Way<'a> {
    links: &'a MachineLinks,
    stream: &'a mut Stream,
    ports: &'a [Port],
    now: Timestamp,
}

impl Way<'_> {
    /// The bytes a packet holds on the link of the port at `port` of the table, and the link's
    /// longest queue.
    fn packet(&self, port: usize) -> (usize, Option<u64>) {
        let (mtu, queue) = self.links.bounds(station::end_of(port));
        ((mtu as usize).saturating_sub(HEADERS).max(1), queue)
    }
}

impl Line for Way<'_> {
    fn send(&mut self, segment: Segment) -> Timestamp {
        // What was to leave by a port that went down is lost.
        let Some(port) = station::leads(self.ports, *segment.from.ip(), *segment.to.ip()) else {
            return self.now;
        };
        let bytes = if let What::Data { bytes, .. } = &segment.what { bytes.len() } else { 0 };
        let packet = self.packet(port).0;
        let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
        let size = Size {
            wire_len: count(bytes + AROUND * bytes.div_ceil(packet).max(1)),
            unit: count(bytes.min(packet) + HEADERS),
        };
        let route = Route {
            from: LinkAddress::Ip(IpAddr::V4(*segment.from.ip())),
            to: LinkAddress::Ip(IpAddr::V4(*segment.to.ip())),
            flow: flow(segment.from, segment.to),
        };
        self.links.send(station::end_of(port), Parcel::message(PROTOCOL, route, size, segment), self.now)
    }

    fn train(&mut self, from: Ipv4Addr, to: Ipv4Addr) -> usize {
        let Some(port) = station::leads(self.ports, from, to) else { return TRAIN };
        let (packet, queue) = self.packet(port);
        let least = packet.min(TRAIN);
        // Half of the queue, so that two trains stand in it.
        let packets = queue.map_or(usize::MAX, |q| usize::try_from(q / 2).unwrap_or(usize::MAX) / (packet + AROUND));
        let most = packets.saturating_mul(packet).clamp(least, TRAIN);
        if !run::scheduled() || most == least {
            return most;
        }
        least + usize::try_from(self.stream.below((most - least + 1) as u64)).unwrap_or(0)
    }

    fn number(&mut self) -> u64 {
        self.stream.below(u64::MAX) + 1
    }

    fn is_own(&self, at: Ipv4Addr) -> bool {
        station::owns(self.ports, at)
    }
}

/// The flow of what `from` sends `to`.
fn flow(from: SocketAddrV4, to: SocketAddrV4) -> u64 {
    let end = |a: SocketAddrV4| (u64::from(a.ip().to_bits()) << 16) | u64::from(a.port());
    end(from).wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ end(to)
}

impl Network {
    /// A segment off a link reaches the machine at `now`.
    pub(crate) fn take_segment(&self, segment: &Segment, now: Timestamp) {
        let mut s = self.lock();
        s.now = now;
        s.with_far(|far, now, way| far.take(segment, now, way));
    }
}

impl State {
    /// Whether a program of the machine takes calls at `at`, one of its addresses: a TCP socket that
    /// listens there, or a UDP socket bound there.
    pub(crate) fn listens(&self, at: SocketAddr) -> bool {
        let its = self.ports.iter().any(|p| p.spec.address.is_some_and(|a| at.ip() == a.ip));
        let bound = |local: Option<SocketAddr>| local.is_some_and(|l| answers(l, at));
        let tcp = || self.tcp.values().any(|t| matches!(t.role, Role::Listening { .. }) && bound(t.local));
        its && (tcp() || self.udp.values().any(|u| bound(u.local)))
    }
}

/// Memory of a program that the card still reads: a send without a copy, which the peer has yet to
/// acknowledge.
pub(super) struct Lent {
    socket: u32,
    conn: ConnId,
    send: u32,
    /// The offset after its last byte.
    upto: u64,
    /// The dma-buf, where the bytes are in it, and what they were; `None` for ordinary memory.
    memory: Option<Sent>,
}

impl State {
    /// Lets `f` work on the connections to other machines, and enters those that a listener took
    /// into its socket's queue.
    fn with_far<T>(&mut self, f: impl FnOnce(&mut Far<Doorway>, Timestamp, &mut Way<'_>) -> T) -> T {
        let mut way = Way {
            links: &self.links,
            stream: &mut self.stream,
            ports: &self.ports,
            now: self.now,
        };
        let answer = f(&mut self.far, self.now, &mut way);
        for told in self.far.told() {
            let Told::Admitted(listener, conn) = told else { continue };
            let Some(pair) = self.far.pair(conn) else { continue };
            for s in self.tcp.values_mut() {
                if let Role::Listening { waiting, far: Some(far), .. } = &mut s.role
                    && *far == listener
                {
                    waiting.push_back(Waiting {
                        peer: pair.far.into(),
                        local: pair.own.into(),
                        conn: Some(conn),
                    });
                }
            }
        }
        self.give_back_lent();
        answer
    }

    /// Reports the sends without a copy that the peer has acknowledged, or that nobody sends any
    /// more. Until then a segment may be lost, and the card read the memory again.
    fn give_back_lent(&mut self) {
        while let Some(at) = self.lent.iter().position(|l| self.far.acked(l.conn).is_none_or(|acked| acked >= l.upto)) {
            let Lent { socket, send, memory, .. } = self.lent.remove(at);
            self.tcp_send_done(socket, send, memory.as_ref());
        }
    }

    /// Send `send` of socket `id`, just written to `conn`, keeps its memory until the peer has it.
    pub(super) fn far_lends(&mut self, id: u32, conn: ConnId, send: u32, memory: Option<Sent>) {
        let upto = self.far.written(conn);
        self.lent.push(Lent { socket: id, conn, send, upto, memory });
        self.give_back_lent();
    }

    /// Whether socket `id`'s connection leaves by `port`; one inside the machine leaves by none.
    pub(super) fn far_leaves_by(&self, id: u32, port: usize) -> io::Result<bool> {
        let Some(pair) = self.far_conn(id).and_then(|conn| self.far.pair(conn)) else { return Ok(true) };
        Ok(self.route(IpAddr::V4(*pair.own.ip()), IpAddr::V4(*pair.far.ip()))?.is_some_and(|(by, _)| by == port))
    }

    /// When a connection to another machine next has something to do by itself.
    pub(super) fn far_deadline(&self) -> Option<Timestamp> {
        self.far.deadline()
    }

    /// Does what those connections have to do by `now`; 1 if there was something.
    pub(super) fn far_settled(&mut self, now: Timestamp) -> u64 {
        if self.far_deadline().is_none_or(|due| due > now) {
            return 0;
        }
        self.now = now;
        self.with_far(|far, now, way| far.tick(now, way));
        1
    }

    /// The connection to another machine that socket `id` is.
    pub(super) fn far_conn(&self, id: u32) -> Option<ConnId> {
        match self.tcp.get(&id)?.role {
            Role::Far(conn) => Some(conn),
            _ => None,
        }
    }

    /// The own address and the far one of a dial from `bound` to `at`, if `at` is on another
    /// machine.
    pub(super) fn far_route(&self, bound: Option<SocketAddr>, at: SocketAddr) -> io::Result<Option<(Ipv4Addr, SocketAddrV4)>> {
        let SocketAddr::V4(to) = at else { return Ok(None) };
        if !self.links.is_shared() {
            return Ok(None);
        }
        if to.ip().is_multicast() || to.ip().is_broadcast() || self.is_broadcast(at.ip()) {
            return Err(errno(libc::ENETUNREACH));
        }
        let bound = bound.map_or(IpAddr::V4(Ipv4Addr::UNSPECIFIED), |b| b.ip());
        let leaves = self.route(bound, at.ip())?.filter(|_| !station::owns(&self.ports, *to.ip()));
        Ok(leaves.map(|(_, from)| (from, to)))
    }

    /// `connect(2)` of socket `id`, `fd`, to another machine.
    ///
    /// # Errors
    ///
    /// `EINPROGRESS` once it dials.
    pub(crate) fn tcp_dial_far(&mut self, id: u32, pair: Pair, fd: BorrowedFd<'_>) -> io::Result<()> {
        if Linux.getpeername(fd).is_ok() {
            // The pair of a connection that lived and died cannot be taken from under the program.
            return Err(errno(libc::EISCONN));
        }
        let half = HalfSocket::Alone(fd.try_clone_to_owned()?);
        let options = self.tcp(id)?.options();
        let conn = self.with_far(|far, now, way| far.dial(pair, half, options, now, way))?;
        let s = self.tcp(id)?;
        (s.local, s.peer, s.role) = (Some(pair.own.into()), Some(pair.far.into()), Role::Far(conn));
        Err(errno(libc::EINPROGRESS))
    }

    /// `connect(2)` once more, on a socket that dialled another machine: `Ok` tells, once, that it
    /// is connected. After a failure it may dial anew.
    pub(super) fn far_dialled(&mut self, id: u32, conn: ConnId) -> io::Result<()> {
        let again = self.far.dial_again(conn);
        if let Err(e) = again
            && !matches!(e, CallError::Dialling | CallError::Connected)
        {
            self.with_far(|far, now, way| far.close(conn, now, way));
            let s = self.tcp(id)?;
            (s.role, s.peer) = (Role::Fresh, None);
        }
        Ok(again?)
    }

    /// The listening socket `id` takes connections from other machines too, up to its program's
    /// `backlog`.
    pub(super) fn far_listens(&mut self, id: u32, backlog: u32) {
        let Some(s) = self.tcp.get_mut(&id).filter(|_| self.links.is_shared()) else { return };
        let options = s.options();
        if let Some(SocketAddr::V4(at)) = s.local
            && !at.ip().is_loopback()
            && let Role::Listening { name, far, .. } = &mut s.role
        {
            let backlog = usize::try_from(backlog).unwrap_or(usize::MAX);
            *far = Some(self.far.listen(at, backlog, options, Doorway(name.clone())));
        }
    }

    /// Tells the store how many callers from inside the machine wait at socket `id`, whose queue
    /// they share.
    pub(super) fn far_recounted(&mut self, id: u32) {
        if let Some(Role::Listening { waiting, far: Some(far), .. }) = self.tcp.get(&id).map(|s| &s.role) {
            self.far.others(*far, waiting.iter().filter(|w| w.conn.is_none()).count());
        }
    }

    /// The last descriptor of a socket that was `role` is closed.
    pub(super) fn far_closed(&mut self, role: &Role) {
        match role {
            Role::Far(conn) => self.with_far(|far, now, way| far.close(*conn, now, way)),
            Role::Listening { far: Some(listener), .. } => self.with_far(|far, _, way| far.close_listener(*listener, way)),
            _ => {}
        }
    }

    /// Socket `id` has other options now.
    pub(super) fn far_set(&mut self, id: u32) -> io::Result<()> {
        let s = self.tcp(id)?;
        let options = s.options();
        match s.role {
            Role::Far(conn) => self.far.set(conn, options, self.now),
            Role::Listening { far: Some(listener), .. } => self.far.set_listener(listener, options),
            _ => {}
        }
        Ok(())
    }

    /// Whether socket `id` is connected to another machine, or dials one.
    pub(crate) fn is_far(&self, id: u32) -> bool {
        self.far_conn(id).is_some()
    }

    /// The same, once there is a pair under the program's socket.
    pub(crate) fn far_pairs(&self, id: u32) -> bool {
        self.is_far(id) && !self.far_dials(id)
    }

    /// Does the work that bytes moved by the program leave on socket `id`'s connection.
    pub(crate) fn far_look(&mut self, id: u32) {
        if let Some(conn) = self.far_conn(id) {
            self.with_far(|far, now, way| far.look(conn, now, way));
        }
    }

    /// Whether socket `id`'s bytes go to another machine; its refusal of them, if it is to refuse.
    pub(crate) fn far_may_send(&mut self, id: u32) -> io::Result<bool> {
        let Some(conn) = self.far_conn(id) else { return Ok(false) };
        self.far.may_send(conn)?;
        Ok(true)
    }

    /// What a receive on socket `id` answers, its pair having answered `read`; a socket with no
    /// connection to another machine answers that.
    pub(crate) fn far_read(&mut self, id: u32, read: io::Result<usize>) -> io::Result<usize> {
        let Some(conn) = self.far_conn(id) else { return read };
        self.far_look(id);
        match read {
            Ok(n) if n > 0 => Ok(n),
            _ => Ok(self.far.no_bytes(conn).map(|()| 0)?),
        }
    }

    /// Whether socket `id` waits for another machine's answer to its dial.
    pub(crate) fn far_dials(&self, id: u32) -> bool {
        /// `TCP_INFO`'s `SYN_SENT`.
        const SYN_SENT: u8 = 2;
        self.far_conn(id).is_some_and(|conn| self.far.state(conn) == Some(SYN_SENT))
    }

    /// Whether some connection to another machine shows more, or less, than its pair does.
    pub(crate) fn far_shows(&self) -> bool {
        self.far.shows()
    }

    /// What a poll of socket `id` for `asked` shows of its connection to another machine, the pair
    /// having shown `revents`.
    pub(crate) fn far_revents(&self, id: u32, revents: i16, asked: i16) -> i16 {
        self.far_conn(id).map_or(revents, |conn| self.far.revents(conn, asked, revents))
    }

    /// `shutdown(2)` of socket `id`, whose pair's writing side is shut already if it was asked for;
    /// `None` when the pair is all there is.
    pub(crate) fn far_shut(&mut self, id: u32, how: Shutdown) -> Option<io::Result<()>> {
        let conn = self.far_conn(id)?;
        let how = match how {
            Shutdown::Read => How::Read,
            Shutdown::Write => How::Write,
            Shutdown::Both => How::Both,
        };
        Some(self.with_far(|far, now, way| far.shut(conn, how, now, way)).map_err(io::Error::from))
    }

    /// An option of socket `id` that says when a connection asks its peer again or gives it up.
    pub(crate) fn tcp_timing(&mut self, id: u32, opt: SockOpt) -> io::Result<()> {
        let s = self.tcp(id)?;
        match opt {
            SockOpt::KeepAlive(idle) => {
                s.keeps_alive = idle.is_some();
                s.keep_alive.idle = idle.unwrap_or(s.keep_alive.idle);
            }
            SockOpt::KeepAliveInterval(interval) => s.keep_alive.interval = interval,
            SockOpt::KeepAliveCount(count) => s.keep_alive.count = count,
            SockOpt::TcpUserTimeout(most) => s.user_timeout = (!most.is_zero()).then_some(most),
            _ => {}
        }
        self.far_set(id)
    }
}
