//! UDP sockets: datagrams between two ends of the world's own machine, each kept here with what
//! came beside it until the program reads it. The descriptor the program holds is one end of a
//! Unix pair, whose other end is the socket's own: it has a byte to read for each datagram that
//! arrived, so a poll, an edge and a ring's poll on the descriptor are the kernel's own.
//!
//! The loopback loses a datagram in one way: its receiver's buffer is full. What the world's faults
//! say of datagrams comes on top: each is lost with a chance, or overtakes ones not yet read. A
//! datagram nobody is bound to receive is refused, which a connected sender learns at its next call.

use std::{
    collections::{BTreeSet, VecDeque},
    format, io, iter,
    net::{IpAddr, Ipv4Addr, SocketAddr, SocketAddrV4},
    ops::Range,
    os::fd::{AsFd as _, BorrowedFd, OwnedFd},
    string::String,
    vec::Vec,
};

use worldports::{Ecn, MtuDiscover, RecvMsg, SendFlags, SendMsg, Shutdown, SockOpt, Timestamp, TimestampFlags, TxReport, TxStamp, WallTime, ZeroCopySends};

use super::{
    State, errno,
    station::Departure,
    stream::{answers, loopback, unspecified},
};
use crate::{os::ring::Stream, points::WHOLE, sched::run};
use cleantest_process::kernel as raw;

/// The most bytes one datagram carries over IPv4: 65,535 less the IP and UDP headers.
const MOST_BYTES: usize = 65_507;
/// The most datagrams one send is cut into (`UDP_MAX_SEGMENTS`).
const MOST_SEGMENTS: usize = 128;
/// The receive buffer a socket starts with (`net.core.rmem_default`).
const ROOM: usize = 212_992;
/// The most bytes, and the most datagrams, that the kernel joins into one read (`UDP_GRO`).
const MOST_JOINED: (usize, usize) = (65_535, 64);
/// What a queued datagram takes of the buffer beside its bytes: the kernel's own record of it.
const OVERHEAD: usize = 768;
/// The limited broadcast address.
const EVERYONE: IpAddr = IpAddr::V4(Ipv4Addr::BROADCAST);

/// One UDP socket.
pub(super) struct Udp {
    v6: bool,
    pub(super) local: Option<SocketAddr>,
    peer: Option<SocketAddr>,
    options: Options,
    /// The error the next call, or `SO_ERROR`, answers once.
    error: Option<i32>,
    queue: VecDeque<Datagram>,
    /// The bytes of the buffer the queue takes.
    held: usize,
    dropped: u64,
    /// The directions shut down: receiving, sending.
    shut: (bool, bool),
    /// The number of the next zero-copy send, and of the next stamped one.
    next_send: (u32, u32),
    reports: VecDeque<TxReport>,
    /// The socket's own end of the descriptor's pair.
    end: OwnedFd,
}

/// The options that change an answer.
#[derive(Default)]
struct Options {
    reuse_addr: bool,
    reuse_port: bool,
    broadcast: bool,
    room: Option<usize>,
    stamps: TimestampFlags,
    tos: u8,
    recv_tos: bool,
    pkt_info: bool,
    zero_copy: bool,
    segment: Option<u16>,
    discover: Option<MtuDiscover>,
    gro: bool,
    groups: BTreeSet<IpAddr>,
    no_multicast_loop: bool,
}

/// A datagram that arrived, or several of one send, `stride` bytes each, taken as one.
struct Datagram {
    bytes: Vec<u8>,
    stride: Option<u16>,
    from: SocketAddr,
    to: IpAddr,
    ecn: Ecn,
    at: WallTime,
    /// How many later ones have overtaken it.
    overtaken: u8,
}

impl Udp {
    pub(super) const fn groups(&self) -> &BTreeSet<IpAddr> {
        &self.options.groups
    }

    /// Joins a datagram off a link to the last one queued, as the card and the kernel do for one
    /// of the same sender that follows it at once; whether it was.
    fn joins(&mut self, d: &Datagram) -> bool {
        let (gro, room) = (self.options.gro, self.room());
        let Some(last) = self.queue.back_mut().filter(|_| gro) else { return false };
        let stride = last.stride.map_or(last.bytes.len(), usize::from);
        let alike = (last.from, last.to, last.ecn) == (d.from, d.to, d.ecn);
        // A shorter one ends the run.
        let follows = stride > 0 && last.bytes.len() % stride == 0 && (1..=stride).contains(&d.bytes.len());
        let total = last.bytes.len() + d.bytes.len();
        if !alike || !follows || total > MOST_JOINED.0 || total.div_ceil(stride) > MOST_JOINED.1 || self.held + d.bytes.len() > room {
            return false;
        }
        last.stride = u16::try_from(stride).ok();
        last.bytes.extend_from_slice(&d.bytes);
        self.held += d.bytes.len();
        true
    }

    fn room(&self) -> usize {
        self.options.room.unwrap_or(ROOM)
    }

    /// Whether a datagram from `from` to `to` is this socket's, and how closely it asks for it.
    fn takes(&self, from: SocketAddr, to: SocketAddr) -> Option<u8> {
        let local = self.local?;
        if to.ip().is_multicast() {
            return (local.port() == to.port() && self.options.groups.contains(&to.ip())).then_some(0);
        }
        if to.ip() == EVERYONE {
            return (!self.v6 && local.port() == to.port()).then_some(0);
        }
        let mine = answers(local, to) && self.peer.is_none_or(|p| p == from);
        mine.then(|| u8::from(self.peer.is_some()) * 2 + u8::from(!local.ip().is_unspecified()))
    }

    /// Queues `d`, and wakes a wait on the descriptor; dropped when the buffer is full. It may
    /// overtake the last of the queue, as long as at most `reorder` ever overtake one.
    fn arrived(&mut self, d: Datagram, reorder: u8, stream: &mut Stream) {
        let takes = d.bytes.len() + OVERHEAD;
        if self.shut.0 || self.held + takes > self.room() {
            self.dropped += 1;
            return;
        }
        self.held += takes;
        if reorder == 0 {
            self.queue.push_back(d);
        } else {
            let may = self.queue.iter().rev().take(reorder.into()).take_while(|q| q.overtaken < reorder).count();
            let ahead = usize::try_from(stream.below(may as u64 + 1)).unwrap_or(0);
            let place = self.queue.len() - ahead;
            self.queue.range_mut(place..).for_each(|q| q.overtaken += 1);
            self.queue.insert(place, d);
        }
        raw::nudge(self.end.as_fd());
    }
}

/// Whether no other socket may have `at` while `o` has its own address.
fn clash(o: &Udp, at: SocketAddr, reuse: (bool, bool)) -> bool {
    let shared = reuse.0 && o.options.reuse_addr || reuse.1 && o.options.reuse_port;
    !shared && o.local.is_some_and(|b| answers(b, at) || answers(at, b))
}

impl State {
    /// `socket(AF_INET, SOCK_DGRAM)`: the socket's number; `end` is its side of the pair.
    pub(crate) fn udp_new(&mut self, v6: bool, end: OwnedFd) -> u32 {
        let id = self.number();
        self.udp.insert(
            id,
            Udp {
                v6,
                local: None,
                peer: None,
                options: Options::default(),
                error: None,
                queue: VecDeque::new(),
                held: 0,
                dropped: 0,
                shut: (false, false),
                next_send: (0, 0),
                reports: VecDeque::new(),
                end,
            },
        );
        id
    }

    /// The last descriptor of `id` is closed: its port is free, and a drop is told.
    pub(crate) fn udp_closed(&mut self, id: u32) {
        let Some(s) = self.udp.remove(&id) else { return };
        if s.dropped > 0 {
            let at = s.local.map_or_else(String::new, |a| format!(" {a}"));
            self.note("udp", format!("udp{at}: {} datagrams dropped, the receive buffer full", s.dropped));
        }
    }

    fn udp(&mut self, id: u32) -> io::Result<&mut Udp> {
        self.udp.get_mut(&id).ok_or_else(|| errno(libc::EBADF))
    }

    fn udp_port(&mut self) -> io::Result<u16> {
        let taken = self.udp.values().filter_map(|s| s.local).map(|a| a.port()).collect();
        self.ephemeral(&taken)
    }

    /// `bind(2)`: `EADDRINUSE` while a socket that does not share its port is bound to one that
    /// overlaps. Every address is the machine's.
    pub(crate) fn udp_bind(&mut self, id: u32, mut at: SocketAddr) -> io::Result<()> {
        let s = self.udp(id)?;
        let reuse = (s.options.reuse_addr, s.options.reuse_port);
        if s.local.is_some() {
            return Err(errno(libc::EINVAL));
        }
        if s.v6 != at.is_ipv6() {
            return Err(errno(libc::EAFNOSUPPORT));
        }
        if !self.may_bind(at.ip()) {
            return Err(errno(libc::EADDRNOTAVAIL));
        }
        if at.port() == 0 {
            at.set_port(self.udp_port()?);
        } else if self.udp.values().any(|o| clash(o, at, reuse)) {
            return Err(errno(libc::EADDRINUSE));
        }
        self.udp(id)?.local = Some(at);
        Ok(())
    }

    /// `connect(2)`: the one peer the socket sends to and receives from.
    pub(crate) fn udp_connect(&mut self, id: u32, mut at: SocketAddr) -> io::Result<()> {
        let s = self.udp(id)?;
        if s.v6 != at.is_ipv6() {
            return Err(errno(libc::EAFNOSUPPORT));
        }
        if at.ip() == EVERYONE && !s.options.broadcast {
            return Err(errno(libc::EACCES));
        }
        if at.ip().is_unspecified() {
            at.set_ip(loopback(s.v6));
        }
        let port = match s.local {
            Some(local) => local.port(),
            None => self.udp_port()?,
        };
        let s = self.udp(id)?;
        let bound = s.local.map(|l| l.ip()).filter(|ip| !ip.is_unspecified());
        let route = self.route(bound.unwrap_or(unspecified(at.is_ipv6())), at.ip())?;
        let ip = bound.or(route.map(|(_, ip)| ip.into())).unwrap_or(at.ip());
        let s = self.udp(id)?;
        s.local = Some(SocketAddr::new(ip, port));
        s.peer = Some(at);
        Ok(())
    }

    /// `getsockname(2)`.
    pub(crate) fn udp_local(&mut self, id: u32) -> io::Result<SocketAddr> {
        let s = self.udp(id)?;
        Ok(s.local.unwrap_or(SocketAddr::new(unspecified(s.v6), 0)))
    }

    /// `getpeername(2)`.
    pub(crate) fn udp_peer(&mut self, id: u32) -> io::Result<SocketAddr> {
        self.udp(id)?.peer.ok_or_else(|| errno(libc::ENOTCONN))
    }

    /// `SO_ERROR`: the pending error, taken.
    pub(crate) fn udp_error(&mut self, id: u32) -> io::Result<i32> {
        Ok(self.udp(id)?.error.take().unwrap_or(0))
    }

    /// `SO_DOMAIN`.
    pub(crate) fn udp_domain(&mut self, id: u32) -> io::Result<i32> {
        Ok(if self.udp(id)?.v6 { libc::AF_INET6 } else { libc::AF_INET })
    }

    /// `SO_RCVBUF`, as the kernel reports it.
    pub(crate) fn udp_room(&mut self, id: u32) -> io::Result<i32> {
        Ok(i32::try_from(self.udp(id)?.room()).unwrap_or(i32::MAX))
    }

    /// `shutdown(2)`: `ENOTCONN` for a socket with no peer, whose directions close all the same.
    pub(crate) fn udp_shutdown(&mut self, id: u32, how: Shutdown) -> io::Result<()> {
        let s = self.udp(id)?;
        s.shut.0 |= how != Shutdown::Write;
        s.shut.1 |= how != Shutdown::Read;
        if s.peer.is_some() { Ok(()) } else { Err(errno(libc::ENOTCONN)) }
    }

    /// `setsockopt(2)`: whether the model keeps `opt`, or takes it as one that changes nothing
    /// here. `None` for an option a UDP socket does not have.
    pub(crate) fn udp_set(&mut self, id: u32, opt: SockOpt, now: Timestamp) -> io::Result<Option<()>> {
        let s = self.udp(id)?;
        let v6 = s.v6;
        let o = &mut s.options;
        match opt {
            SockOpt::ReuseAddr(on) => o.reuse_addr = on,
            SockOpt::ReusePort(on) => o.reuse_port = on,
            SockOpt::Broadcast(on) => o.broadcast = on,
            // The kernel doubles what it is asked for, to cover its own records.
            SockOpt::RecvBuffer(n) => o.room = Some(n.saturating_mul(2).max(2304)),
            SockOpt::Timestamping(flags) => o.stamps = flags,
            SockOpt::Tos(tos) => o.tos = tos,
            SockOpt::RecvTos(on) => o.recv_tos = on,
            SockOpt::PktInfo(on) => o.pkt_info = on,
            SockOpt::ZeroCopy(on) => o.zero_copy = on,
            SockOpt::UdpSegment(n) => o.segment = (n > 0).then_some(n),
            SockOpt::MtuDiscover(how) => o.discover = Some(how),
            SockOpt::UdpGro(on) => o.gro = on,
            SockOpt::MulticastLoop(on) => o.no_multicast_loop = !on,
            SockOpt::MulticastJoin { group, .. } => {
                if !group.is_multicast() || group.is_ipv6() != v6 {
                    return Err(errno(libc::EINVAL));
                }
                if !o.groups.insert(group) {
                    return Err(errno(libc::EADDRINUSE));
                }
            }
            SockOpt::MulticastLeave { group, .. } => {
                if !o.groups.remove(&group) {
                    return Err(errno(libc::EADDRNOTAVAIL));
                }
            }
            SockOpt::SendBuffer(_) | SockOpt::Ttl(_) | SockOpt::MulticastTtl(_) | SockOpt::BusyPoll(_) | SockOpt::PreferBusyPoll(_) | SockOpt::BusyPollBudget(_) | SockOpt::KeepAlive(_) => {}
            _ => return Ok(None),
        }
        if let SockOpt::MulticastJoin { group, .. } | SockOpt::MulticastLeave { group, .. } = opt {
            self.group_changed(group, now);
        }
        Ok(Some(()))
    }

    /// `sendmsg(2)`: the datagrams of `msg` to every socket of the machine bound to take them, or
    /// out of the port that leads to the address.
    pub(crate) fn udp_send(&mut self, id: u32, msg: &SendMsg<'_>, (now, at): (Timestamp, WallTime)) -> io::Result<usize> {
        let (meta, len) = (&msg.meta, msg.bytes.len());
        let port = match self.udp(id)?.local {
            Some(local) => local.port(),
            None => self.udp_port()?,
        };
        let s = self.udp(id)?;
        if let Some(e) = s.error.take() {
            return Err(errno(e));
        }
        if s.shut.1 {
            return Err(errno(libc::EPIPE));
        }
        let mut to = meta.to.or(s.peer).ok_or_else(|| errno(libc::EDESTADDRREQ))?;
        if s.v6 != to.is_ipv6() {
            return Err(errno(if s.v6 { libc::EINVAL } else { libc::EAFNOSUPPORT }));
        }
        if to.port() == 0 {
            return Err(errno(libc::EINVAL));
        }
        if to.ip().is_unspecified() {
            to.set_ip(loopback(s.v6));
        }
        let may_broadcast = s.options.broadcast;
        if !may_broadcast && (to.ip() == EVERYONE || self.is_broadcast(to.ip())) {
            return Err(errno(libc::EACCES));
        }
        let s = self.udp(id)?;
        if len > MOST_BYTES {
            return Err(errno(libc::EMSGSIZE));
        }
        let segment = meta.segment.filter(|n| *n > 0).or(s.options.segment).filter(|n| usize::from(*n) < len);
        if segment.is_some_and(|n| len.div_ceil(usize::from(n)) > MOST_SEGMENTS) {
            return Err(errno(libc::EINVAL));
        }
        let local = *s.local.get_or_insert(SocketAddr::new(unspecified(s.v6), port));
        let bound = meta.src.unwrap_or(local.ip());
        let leaves = self.route(bound, to.ip())?;
        let s = self.udp(id)?;
        // One machine: what it sends to an address of its own comes from that address.
        let own = || if to.ip().is_multicast() || to.ip() == EVERYONE { loopback(s.v6) } else { to.ip() };
        let ip = meta.src.unwrap_or_else(|| if local.ip().is_unspecified() { own() } else { local.ip() });
        let from = SocketAddr::new(leaves.map_or(ip, |(_, own)| own.into()), port);
        let ecn = if meta.ecn == Ecn::NotEct { Ecn::from_tos(s.options.tos) } else { meta.ecn };
        if let (Some((port, own)), SocketAddr::V4(to)) = (leaves, to) {
            let departure = Departure {
                from: SocketAddrV4::new(own, from.port()),
                to,
                tos: s.options.tos & !3 | ecn.to_tos(),
                discover: s.options.discover,
                segment,
                now,
            };
            self.send_out(port, &departure, msg.bytes)?;
        }
        let s = self.udp(id)?;
        s.reported(meta.flags.contains(SendFlags::ZEROCOPY), at);
        let heard = !(to.ip().is_multicast() && s.options.no_multicast_loop);
        let connected = s.peer.is_some() && meta.to.is_none_or(|t| Some(t) == s.peer);
        // A group's datagrams, and everyone's, are heard inside the machine too.
        let inside = leaves.is_none() || to.ip().is_multicast() || to.ip() == EVERYONE;
        let takers = if heard && inside { self.takers(from, to) } else { Vec::new() };
        self.met |= !takers.is_empty();
        for taker in &takers {
            let step = segment.map_or(len.max(1), usize::from);
            let (runs, lost) = self.survivors(len, step);
            let Some(r) = self.udp.get_mut(taker) else { continue };
            for run in runs {
                let whole = segment.is_none() || r.options.gro;
                let cut = if whole { run.len().max(1) } else { step };
                let mut rest = &msg.bytes[run];
                loop {
                    let (head, tail) = rest.split_at(cut.min(rest.len()));
                    let datagram = Datagram {
                        bytes: head.into(),
                        stride: segment.filter(|_| whole),
                        from,
                        to: to.ip(),
                        ecn,
                        at,
                        overtaken: 0,
                    };
                    r.arrived(datagram, self.faults.reorder, &mut self.stream);
                    rest = tail;
                    if rest.is_empty() {
                        break;
                    }
                }
            }
            if lost > 0 {
                self.note("udp", format!("{from} -> {to}: {lost} of {} datagrams lost (world.faults.net.datagram)", len.div_ceil(step).max(1)));
            }
        }
        if takers.is_empty() && connected && leaves.is_none() && !to.ip().is_multicast() {
            self.udp(id)?.error = Some(libc::ECONNREFUSED);
        }
        Ok(len)
    }

    /// A datagram comes off a link, for `to`: whether a socket is bound to take it.
    pub(super) fn udp_arrived(&mut self, (from, to): (SocketAddr, SocketAddr), bytes: &[u8], ecn: Ecn, at: WallTime) -> bool {
        let every = if self.is_broadcast(to.ip()) { SocketAddr::new(EVERYONE, to.port()) } else { to };
        let takers = self.takers(from, every);
        self.met |= !takers.is_empty();
        for taker in &takers {
            if self.survivors(bytes.len(), bytes.len().max(1)).1 > 0 {
                self.note("udp", format!("{from} -> {to}: a datagram lost (world.faults.net.datagram)"));
                continue;
            }
            let Some(r) = self.udp.get_mut(taker) else { continue };
            let d = Datagram {
                bytes: bytes.into(),
                stride: None,
                from,
                to: to.ip(),
                ecn,
                at,
                overtaken: 0,
            };
            // Two that come one after the other are often joined, and not always.
            let joined = r.options.gro && self.faults.reorder == 0 && !(run::scheduled() && self.stream.below(4) == 0) && r.joins(&d);
            if !joined {
                r.arrived(d, self.faults.reorder, &mut self.stream);
            }
        }
        !takers.is_empty()
    }

    /// The far end says that nobody has the port of a datagram from `from` to `to`: a socket
    /// connected there learns it at its next call.
    pub(super) fn udp_refused(&mut self, from: SocketAddr, to: SocketAddr) {
        for s in self.udp.values_mut().filter(|s| s.peer == Some(to) && s.local.is_some_and(|l| answers(l, from))) {
            s.error = Some(libc::ECONNREFUSED);
            raw::nudge(s.end.as_fd());
        }
    }

    /// Which of a send's `len` bytes reach one receiver, the send being a datagram for each `step`
    /// of them: the runs left between the datagrams lost, and how many were.
    fn survivors(&mut self, len: usize, step: usize) -> (Vec<Range<usize>>, usize) {
        if self.faults.loss == 0 {
            return (iter::once(0..len).collect(), 0);
        }
        let (mut runs, mut lost) = (Vec::<Range<usize>>::new(), 0);
        for k in 0..len.div_ceil(step).max(1) {
            let one = k * step..len.min((k + 1) * step);
            if self.stream.below(WHOLE.into()) < self.faults.loss.into() {
                lost += 1;
                continue;
            }
            match runs.last_mut().filter(|run| run.end == one.start) {
                Some(run) => run.end = one.end,
                None => runs.push(one),
            }
        }
        (runs, lost)
    }

    /// The sockets a datagram reaches: every one of a group's or a broadcast's, else the one that
    /// asks for it most closely, the sender's port choosing among those that share.
    fn takers(&self, from: SocketAddr, to: SocketAddr) -> Vec<u32> {
        let found: Vec<(u8, u32)> = self.udp.iter().filter_map(|(id, s)| Some((s.takes(from, to)?, *id))).collect();
        if to.ip().is_multicast() || to.ip() == EVERYONE {
            return found.into_iter().map(|(_, id)| id).collect();
        }
        let closest = found.iter().map(|(close, _)| *close).max();
        let found: Vec<u32> = found.into_iter().filter(|(close, _)| Some(*close) == closest).map(|(_, id)| id).collect();
        found.get(usize::from(from.port()) % found.len().max(1)).copied().into_iter().collect()
    }

    /// `recvmsg(2)` on the program's end `fd`: the next datagram, cut to the buffer, and what came
    /// beside it.
    pub(crate) fn udp_recv(&mut self, id: u32, fd: BorrowedFd<'_>, msg: &mut RecvMsg<'_>) -> io::Result<usize> {
        let s = self.udp(id)?;
        if let Some(e) = s.error.take() {
            if s.queue.is_empty() {
                raw::drained(fd);
            }
            return Err(errno(e));
        }
        let Some(d) = s.queue.pop_front() else {
            return if s.shut.0 { Ok(0) } else { Err(errno(libc::EAGAIN)) };
        };
        s.held -= d.bytes.len() + OVERHEAD;
        if s.queue.is_empty() {
            raw::drained(fd);
        }
        let n = d.bytes.len().min(msg.buf.len());
        msg.buf[..n].copy_from_slice(&d.bytes[..n]);
        let stamped = s.options.stamps.contains(TimestampFlags::RX_SOFTWARE) && s.options.stamps.contains(TimestampFlags::SOFTWARE);
        let m = &mut msg.meta;
        *m = worldports::RecvMeta::default();
        m.len = n;
        m.from = Some(d.from);
        m.dst = s.options.pkt_info.then_some(d.to);
        m.ecn = if s.options.recv_tos { d.ecn } else { Ecn::NotEct };
        m.stride = d.stride.filter(|_| s.options.gro);
        m.truncated = n < d.bytes.len();
        m.software_stamp = stamped.then_some(d.at);
        Ok(n)
    }

    /// The length of the next datagram, left where it is.
    pub(crate) fn udp_waiting(&mut self, id: u32) -> io::Result<usize> {
        let s = self.udp(id)?;
        if let Some(e) = s.error {
            return Err(errno(e));
        }
        match s.queue.front() {
            Some(d) => Ok(d.bytes.len()),
            None if s.shut.0 => Ok(0),
            None => Err(errno(libc::EAGAIN)),
        }
    }

    /// `recvmsg(MSG_ERRQUEUE)`: the next stamp, or the next run of sends done.
    pub(crate) fn udp_report(&mut self, id: u32) -> io::Result<TxReport> {
        let reports = &mut self.udp(id)?.reports;
        let mut report = reports.pop_front().ok_or_else(|| errno(libc::EAGAIN))?;
        if let TxReport::ZeroCopyDone { sends, .. } = &mut report {
            while let Some(TxReport::ZeroCopyDone { sends: next, .. }) = reports.front()
                && next.first == sends.last.wrapping_add(1)
            {
                sends.last = next.last;
                reports.pop_front();
            }
        }
        Ok(report)
    }

    /// Whether a poll of some UDP socket shows more than its descriptor does.
    pub(super) fn udp_shows(&self) -> bool {
        self.udp.values().any(|s| !s.reports.is_empty() || s.error.is_some())
    }

    /// What a poll of `id` shows, its descriptor having shown `revents`.
    pub(crate) fn udp_revents(&self, id: u32, revents: i16, asked: i16) -> i16 {
        match self.udp.get(&id) {
            Some(s) if s.error.is_some() => revents | libc::POLLERR | (asked & libc::POLLIN),
            Some(s) if !s.reports.is_empty() => revents | libc::POLLERR,
            _ => revents,
        }
    }

    /// The journal's words for `id`.
    pub(crate) fn udp_name(&self, id: u32) -> String {
        match self.udp.get(&id).map(|s| (s.local, s.peer)) {
            Some((Some(local), Some(peer))) => format!("udp {local} {peer}"),
            Some((Some(local), None)) => format!("udp {local}"),
            _ => String::from("udp"),
        }
    }
}

impl Udp {
    /// A send's reports: its stamp, if the socket asks for one, and the zero-copy send done. The
    /// loopback always copies.
    fn reported(&mut self, zero_copy: bool, at: WallTime) {
        let stamps = self.options.stamps;
        if stamps.contains(TimestampFlags::TX_SOFTWARE) {
            let id = self.next_send.1;
            self.next_send.1 = id.wrapping_add(1);
            self.reports.push_back(TxReport::Stamp(TxStamp {
                id: stamps.contains(TimestampFlags::OPT_ID).then_some(id),
                software: stamps.contains(TimestampFlags::SOFTWARE).then_some(at),
                hardware: None,
            }));
        }
        if zero_copy && self.options.zero_copy {
            let first = self.next_send.0;
            self.next_send.0 = first.wrapping_add(1);
            self.reports.push_back(TxReport::ZeroCopyDone {
                sends: ZeroCopySends { first, last: first },
                copied: true,
            });
        }
    }
}
