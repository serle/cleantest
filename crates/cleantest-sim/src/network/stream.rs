//! The TCP sockets of the world's machine: the addresses, the ports and the devmem state of each, and
//! the connections between two of them. Those to another machine are [`between`](super::between)'s.
//! Inside the machine the bytes travel over a Unix stream socket under each end, so a
//! full buffer, a half close and a reset are the kernel's own.
//!
//! A connection's bytes arrive as they are sent. A flow the test steers to a receive queue with
//! a dma-buf bound lands in that dma-buf, a page at a time, and each page is the program's until
//! its token is given back. A devmem send is reported done only after the port's latency, and a
//! range changed before that is journaled: on a card, the changed bytes may be the ones sent.

use core::{
    ops::{Range, RangeInclusive},
    time::Duration,
};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    format, io,
    net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4},
    string::String,
    sync::Arc,
    vec::Vec,
};

use worldports::{DevmemFragment, DevmemTokens, Timestamp, TxReport, ZeroCopySends};

use super::{
    State, What,
    devmem::Area,
    errno,
    far::{CallError, ConnId, KeepAlive, ListenerId, Options, Pair},
};
use crate::{
    os::{DmaBufObject, ring::Stream},
    sched::run,
};

/// The ports the kernel gives sockets that asked for none (`ip_local_port_range`).
const EPHEMERAL: RangeInclusive<u16> = 32768..=60999;
/// The most fragments one devmem receive answers.
pub(super) const MOST_FRAGMENTS: u64 = 64;
/// The most token runs one give-back takes (`MAX_DONTNEED_TOKENS`).
const MOST_RUNS: usize = 128;
/// The most tokens one give-back frees (`MAX_DONTNEED_FRAGS`).
const MOST_TOKENS: u64 = 1024;
/// The bytes of one fragment: a page of the dma-buf.
pub(super) const PAGE: usize = 4096;

/// One TCP socket.
pub(super) struct Tcp {
    v6: bool,
    pub(super) local: Option<SocketAddr>,
    pub(super) peer: Option<SocketAddr>,
    pub(super) role: Role,
    /// The error `SO_ERROR` answers once.
    error: Option<i32>,
    /// `SO_REUSEADDR`: the port may be bound again while only connections have it.
    reuse: bool,
    /// `SO_KEEPALIVE`, its times, and `TCP_USER_TIMEOUT`.
    pub(super) keeps_alive: bool,
    pub(super) keep_alive: KeepAlive,
    pub(super) user_timeout: Option<Duration>,
    zero_copy: bool,
    /// The number of the next zero-copy send.
    next_send: u32,
    /// The zero-copy sends done and not yet reported.
    done: VecDeque<u32>,
    /// Whether the last of them was copied: a zero-copy send of ordinary memory.
    copied: bool,
    /// The receive queue the flow lands on: a port of the table and its queue.
    pub(super) steered: Option<(usize, u32)>,
    /// The fragments the program holds: each token's binding and page.
    held: BTreeMap<u32, (u32, u64)>,
    next_token: u32,
}

/// The bytes of a dma-buf that a send without a copy reads: where they are, and what they were.
pub(crate) struct Sent {
    pub(crate) buf: Arc<DmaBufObject>,
    pub(crate) at: u64,
    pub(crate) bytes: Vec<u8>,
}

/// What a TCP socket is.
pub(super) enum Role {
    Fresh,
    /// The abstract name its Unix listener has, each connection not yet accepted, and what takes
    /// those from other machines.
    Listening {
        name: Vec<u8>,
        waiting: VecDeque<Waiting>,
        far: Option<ListenerId>,
    },
    /// Connected to another socket of this machine.
    Connected,
    /// It dialled another machine, or was dialled from one.
    Far(ConnId),
    Refused,
}

/// A connection not yet accepted: the connector's address, the listener's, and the connection when it
/// comes from another machine.
pub(super) struct Waiting {
    pub(super) peer: SocketAddr,
    pub(super) local: SocketAddr,
    pub(super) conn: Option<ConnId>,
}

/// What a connect finds.
pub(crate) enum Dialled {
    /// The address is another machine's.
    Far(Pair),
    /// The connection to another machine, dialled before, is up.
    Up,
    /// The abstract name of the listener's Unix socket.
    Listener(Vec<u8>),
    /// Nobody listens: the connection is refused, as the socket tells later.
    Refused,
}

/// How the next receive's bytes land.
pub(crate) enum Landing {
    /// Copied into the program's buffer.
    Copied,
    /// In a dma-buf with room for this many bytes.
    DmaBuf(usize),
    /// On a queue whose dma-buf has no free page: nothing arrives until a token is given back.
    Starved,
}

impl Tcp {
    const fn new(v6: bool) -> Self {
        Self {
            v6,
            local: None,
            peer: None,
            role: Role::Fresh,
            error: None,
            reuse: false,
            keeps_alive: false,
            keep_alive: KeepAlive::USUAL,
            user_timeout: None,
            zero_copy: false,
            next_send: 0,
            done: VecDeque::new(),
            copied: false,
            steered: None,
            held: BTreeMap::new(),
            next_token: 1,
        }
    }

    /// What a connection to another machine goes by.
    pub(super) fn options(&self) -> Options {
        Options {
            reuse: self.reuse,
            keep_alive: self.keeps_alive.then_some(self.keep_alive),
            user_timeout: self.user_timeout,
        }
    }
}

/// The unspecified address of a family.
pub(super) const fn unspecified(v6: bool) -> IpAddr {
    if v6 { IpAddr::V6(Ipv6Addr::UNSPECIFIED) } else { IpAddr::V4(Ipv4Addr::UNSPECIFIED) }
}

/// Whether a socket bound to `bound` answers for `at`.
pub(super) fn answers(bound: SocketAddr, at: SocketAddr) -> bool {
    bound.port() == at.port() && bound.is_ipv4() == at.is_ipv4() && (bound.ip() == at.ip() || bound.ip().is_unspecified())
}

/// The loopback address of a family.
pub(super) const fn loopback(v6: bool) -> IpAddr {
    if v6 { IpAddr::V6(Ipv6Addr::LOCALHOST) } else { IpAddr::V4(Ipv4Addr::LOCALHOST) }
}

impl State {
    /// `socket(AF_INET, SOCK_STREAM)`: the socket's number.
    pub(crate) fn tcp_new(&mut self, v6: bool) -> u32 {
        let id = self.number();
        self.tcp.insert(id, Tcp::new(v6));
        id
    }

    /// The last descriptor of `id` is closed: its port is free, and so is every fragment it held.
    pub(crate) fn tcp_closed(&mut self, id: u32) {
        let Some(s) = self.tcp.remove(&id) else { return };
        self.far_closed(&s.role);
        for (binding, page) in s.held.into_values() {
            self.page_back(binding, page);
        }
    }

    pub(super) fn tcp(&mut self, id: u32) -> io::Result<&mut Tcp> {
        self.tcp.get_mut(&id).ok_or_else(|| errno(libc::EBADF))
    }

    /// A port no TCP socket has.
    fn tcp_port(&mut self) -> io::Result<u16> {
        let mut taken: BTreeSet<u16> = self.tcp.values().filter_map(|s| s.local).map(|a| a.port()).collect();
        taken.extend(self.far.held(self.now).map(|(at, _)| at.port()));
        self.ephemeral(&taken)
    }

    /// Where the machine begins to give ports out in this life of it: drawn, so that a port from
    /// before a crash is not the first one given after it.
    pub(super) fn first_port(draws: &mut Stream) -> u16 {
        let most = u64::from(EPHEMERAL.end() - EPHEMERAL.start());
        EPHEMERAL.start() + u16::try_from(draws.below(most + 1)).unwrap_or(0)
    }

    /// The next port given to a socket that asks for none, outside `taken`.
    pub(super) fn ephemeral(&mut self, taken: &BTreeSet<u16>) -> io::Result<u16> {
        for _ in EPHEMERAL {
            let port = self.next_port;
            self.next_port = if port < *EPHEMERAL.end() { port + 1 } else { *EPHEMERAL.start() };
            if !taken.contains(&port) {
                return Ok(port);
            }
        }
        Err(errno(libc::EADDRINUSE))
    }

    /// `bind(2)`: `EADDRINUSE` while another socket is bound to the port at an address that
    /// overlaps, unless both allow it (`SO_REUSEADDR`) and the other does not listen; a connection
    /// whose program is gone counts as one that does not. A machine alone has every address.
    pub(crate) fn tcp_bind(&mut self, id: u32, mut at: SocketAddr) -> io::Result<()> {
        let s = self.tcp(id)?;
        let reuse = s.reuse;
        if s.local.is_some() {
            return Err(errno(libc::EINVAL));
        }
        if s.v6 != at.is_ipv6() {
            return Err(errno(libc::EAFNOSUPPORT));
        }
        if self.links.is_shared() && !self.may_bind(at.ip()) {
            return Err(errno(libc::EADDRNOTAVAIL));
        }
        let overlaps = |b: SocketAddr| answers(b, at) || answers(at, b);
        if at.port() == 0 {
            at.set_port(self.tcp_port()?);
        } else if self.tcp.values().any(|o| {
            let shared = reuse && o.reuse && !matches!(o.role, Role::Listening { .. });
            !shared && o.local.is_some_and(overlaps)
        }) || self.far.held(self.now).any(|(b, others)| !(reuse && others) && overlaps(b.into()))
        {
            return Err(errno(libc::EADDRINUSE));
        }
        self.tcp(id)?.local = Some(at);
        Ok(())
    }

    /// `listen(2)`: the socket takes connections through the Unix listener `name`; those from
    /// other machines, while its program's `backlog` has room.
    pub(crate) fn tcp_listen(&mut self, id: u32, name: Vec<u8>, backlog: u32) -> io::Result<()> {
        if self.tcp(id)?.local.is_none() {
            let any = unspecified(self.tcp(id)?.v6);
            self.tcp_bind(id, SocketAddr::new(any, 0))?;
        }
        let s = self.tcp(id)?;
        if !matches!(s.role, Role::Fresh) {
            return Err(errno(libc::EINVAL));
        }
        s.role = Role::Listening {
            name,
            waiting: VecDeque::new(),
            far: None,
        };
        self.far_listens(id, backlog);
        Ok(())
    }

    /// `connect(2)` to `at`: who answers there.
    pub(crate) fn tcp_dial(&mut self, id: u32, mut at: SocketAddr) -> io::Result<Dialled> {
        let s = self.tcp(id)?;
        match s.role {
            Role::Fresh => {}
            Role::Listening { .. } | Role::Connected => return Err(errno(libc::EISCONN)),
            Role::Refused => return Err(errno(libc::ECONNREFUSED)),
            Role::Far(conn) => return self.far_dialled(id, conn).map(|()| Dialled::Up),
        }
        if s.v6 != at.is_ipv6() {
            return Err(errno(libc::EAFNOSUPPORT));
        }
        if at.ip().is_unspecified() {
            at.set_ip(loopback(s.v6));
        }
        let bound = s.local;
        if let Some((from, far)) = self.far_route(bound, at)? {
            let port = match bound {
                Some(bound) => bound.port(),
                None => self.tcp_port()?,
            };
            return Ok(Dialled::Far(Pair {
                own: SocketAddrV4::new(from, port),
                far,
            }));
        }
        let local = match bound {
            Some(local) => local,
            None => SocketAddr::new(at.ip(), self.tcp_port()?),
        };
        let found = self.tcp.iter_mut().find_map(|(of, l)| match (&mut l.role, l.local) {
            (Role::Listening { name, waiting, .. }, Some(bound)) if answers(bound, at) => Some((name.clone(), waiting, *of)),
            _ => None,
        });
        let dialled = match found {
            Some((name, waiting, of)) => {
                waiting.push_back(Waiting { peer: local, local: at, conn: None });
                self.far_recounted(of);
                Dialled::Listener(name)
            }
            // No link between machines carries IPv6.
            None if self.links.is_shared() && at.is_ipv6() && !at.ip().is_loopback() => return Err(errno(libc::ENETUNREACH)),
            None => Dialled::Refused,
        };
        let s = self.tcp(id)?;
        s.local = Some(local);
        match dialled {
            Dialled::Listener(_) => {
                s.role = Role::Connected;
                s.peer = Some(at);
            }
            Dialled::Refused => {
                s.role = Role::Refused;
                s.error = Some(libc::ECONNREFUSED);
            }
            Dialled::Far(_) | Dialled::Up => {}
        }
        Ok(dialled)
    }

    /// The Unix connect behind a dial of `id` to `name` failed with `error`: the connection is too.
    pub(crate) fn tcp_dial_failed(&mut self, id: u32, name: &[u8], error: i32) {
        let of = self.tcp.iter_mut().find_map(|(of, s)| match &mut s.role {
            Role::Listening { name: theirs, waiting, .. } if theirs == name => {
                waiting.pop_back();
                Some(*of)
            }
            _ => None,
        });
        if let Some(of) = of {
            self.far_recounted(of);
        }
        if let Some(s) = self.tcp.get_mut(&id) {
            (s.role, s.peer, s.error) = (Role::Refused, None, Some(error));
        }
    }

    /// `accept4(2)`, its Unix connection just taken: the number of the new socket, and its peer.
    pub(crate) fn tcp_accepted(&mut self, listener: u32) -> io::Result<(u32, SocketAddr)> {
        let l = self.tcp(listener)?;
        let (v6, steered, reuse) = (l.v6, l.steered, l.reuse);
        let (keeps_alive, keep_alive, user_timeout) = (l.keeps_alive, l.keep_alive, l.user_timeout);
        let Role::Listening { waiting, .. } = &mut l.role else { return Err(errno(libc::EINVAL)) };
        let Waiting { peer, local, conn } = waiting.pop_front().ok_or_else(|| errno(libc::ECONNABORTED))?;
        match conn {
            Some(conn) => self.far.accepted(conn),
            None => self.far_recounted(listener),
        }
        let id = self.tcp_new(v6);
        let s = self.tcp(id)?;
        let role = conn.map_or(Role::Connected, Role::Far);
        (s.local, s.peer, s.role, s.steered, s.reuse) = (Some(local), Some(peer), role, steered, reuse);
        (s.keeps_alive, s.keep_alive, s.user_timeout) = (keeps_alive, keep_alive, user_timeout);
        Ok((id, peer))
    }

    /// `getsockname(2)`: a socket never bound has the unspecified address and port 0.
    pub(crate) fn tcp_local(&mut self, id: u32) -> io::Result<SocketAddr> {
        let s = self.tcp(id)?;
        Ok(s.local.unwrap_or(SocketAddr::new(unspecified(s.v6), 0)))
    }

    /// `getpeername(2)`.
    pub(crate) fn tcp_peer(&mut self, id: u32) -> io::Result<SocketAddr> {
        if let Some(conn) = self.far_conn(id) {
            return Ok(self.far.peer(conn)?.into());
        }
        self.tcp(id)?.peer.ok_or_else(|| errno(libc::ENOTCONN))
    }

    /// `SO_ERROR`: the pending error, taken.
    pub(crate) fn tcp_error(&mut self, id: u32) -> io::Result<i32> {
        if let Some(conn) = self.far_conn(id) {
            return Ok(self.far.error(conn).map_or(0, CallError::errno));
        }
        Ok(self.tcp(id)?.error.take().unwrap_or(0))
    }

    /// The pending error of a connection inside the machine, taken: what its next byte call answers.
    /// One to another machine answers the bytes it has first.
    pub(crate) fn tcp_failed(&mut self, id: u32) -> io::Result<()> {
        if self.is_far(id) {
            return Ok(());
        }
        match self.tcp_error(id)? {
            0 => Ok(()),
            e => Err(errno(e)),
        }
    }

    /// `SO_DOMAIN`.
    pub(crate) fn tcp_domain(&mut self, id: u32) -> io::Result<i32> {
        Ok(if self.tcp(id)?.v6 { libc::AF_INET6 } else { libc::AF_INET })
    }

    /// `TCP_INFO`'s state.
    pub(crate) fn tcp_state(&mut self, id: u32) -> io::Result<u8> {
        Ok(match self.tcp(id)?.role {
            Role::Connected => 1,
            Role::Fresh | Role::Refused => 7,
            Role::Listening { .. } => 10,
            Role::Far(conn) => self.far.state(conn).unwrap_or(7),
        })
    }

    /// `SO_REUSEADDR`.
    pub(crate) fn tcp_reuse(&mut self, id: u32, on: bool) -> io::Result<()> {
        self.tcp(id)?.reuse = on;
        self.far_set(id)
    }

    /// `SO_ZEROCOPY`.
    pub(crate) fn tcp_zero_copy(&mut self, id: u32, on: bool) -> io::Result<()> {
        self.tcp(id)?.zero_copy = on;
        Ok(())
    }

    /// Lands the flow of `id` on `queue` of the interface `name`; a listener's, on each
    /// connection it accepts after.
    pub(super) fn tcp_steer(&mut self, id: u32, name: &str, queue: u32) -> io::Result<()> {
        let port = self.port_named(name)?;
        if queue as usize >= self.ports[port].queues.len() {
            return Err(errno(libc::EINVAL));
        }
        self.tcp(id)?.steered = Some((port, queue));
        Ok(())
    }

    /// How the next bytes of `id` land, at most `most` of them. In a scheduled run a receive now
    /// and then finds bytes the card left out of the dma-buf.
    pub(crate) fn tcp_landing(&mut self, id: u32, most: usize) -> io::Result<Landing> {
        let Some(binding) = self.landing_binding(id)? else { return Ok(Landing::Copied) };
        if run::scheduled() && self.stream.below(8) == 0 {
            return Ok(Landing::Copied);
        }
        let room = self.bindings.get(&binding).map_or(0, |b| b.free.len() as u64);
        if room == 0 {
            return Ok(Landing::Starved);
        }
        let room = usize::try_from(room.min(MOST_FRAGMENTS)).unwrap_or(usize::MAX) * PAGE;
        Ok(Landing::DmaBuf(room.min(most)))
    }

    /// The dma-buf binding of the queue `id`'s flow lands on.
    pub(super) fn landing_binding(&mut self, id: u32) -> io::Result<Option<u32>> {
        let Some((port, queue)) = self.tcp(id)?.steered else { return Ok(None) };
        Ok(self.ports[port].queues[queue as usize].dmabuf)
    }

    /// Puts `bytes`, just taken from `id`'s stream, into the dma-buf they land in, as fragments.
    pub(crate) fn tcp_land(&mut self, id: u32, bytes: &[u8], fragments: &mut Vec<DevmemFragment>) -> io::Result<()> {
        let binding = self.landing_binding(id)?.ok_or_else(|| errno(libc::EFAULT))?;
        for chunk in bytes.chunks(PAGE) {
            let b = self.bindings.get_mut(&binding).ok_or_else(|| errno(libc::EFAULT))?;
            let at = if run::scheduled() { self.stream.below(b.free.len() as u64) } else { 0 };
            let page = b.free.iter().nth(usize::try_from(at).unwrap_or(0)).copied().ok_or_else(|| errno(libc::EFAULT))?;
            b.free.remove(&page);
            let offset = page * PAGE as u64;
            b.write_at(offset, chunk)?;
            let s = self.tcp(id)?;
            let token = s.next_token;
            s.next_token = token.wrapping_add(1);
            s.held.insert(token, (binding, page));
            fragments.push(DevmemFragment::DmaBuf {
                offset,
                len: u32::try_from(chunk.len()).unwrap_or(u32::MAX),
                token,
                binding,
            });
        }
        Ok(())
    }

    /// `SO_DEVMEM_DONTNEED`: the count of tokens freed.
    pub(crate) fn tcp_dontneed(&mut self, id: u32, runs: &[DevmemTokens]) -> io::Result<usize> {
        if runs.is_empty() || runs.len() > MOST_RUNS {
            return Err(errno(libc::EINVAL));
        }
        let (mut freed, mut seen) = (Vec::new(), 0);
        let s = self.tcp(id)?;
        for token in runs.iter().flat_map(|r| (0..r.count).map(|k| r.start.wrapping_add(k))) {
            if seen == MOST_TOKENS {
                break;
            }
            seen += 1;
            freed.extend(s.held.remove(&token));
        }
        let n = freed.len();
        for (binding, page) in freed {
            self.page_back(binding, page);
        }
        Ok(n)
    }

    /// `page` of `binding` is the card's again, if the binding still lives.
    fn page_back(&mut self, binding: u32, page: u64) {
        if let Some(b) = self.bindings.get_mut(&binding) {
            b.free.insert(page);
        }
    }

    /// The bytes a devmem send of `range` reads, with the kernel's refusals.
    pub(crate) fn tcp_devmem_bytes(&mut self, id: u32, binding: u32, range: &Range<u64>) -> io::Result<(Arc<DmaBufObject>, Vec<u8>)> {
        if !self.tcp(id)?.zero_copy {
            return Err(errno(libc::EINVAL));
        }
        let b = self.bindings.get(&binding).filter(|b| b.queues.is_empty()).ok_or_else(|| errno(libc::EINVAL))?;
        let Area::DmaBuf(buf) = &b.area else { return Err(errno(libc::EINVAL)) };
        if range.end > buf.size {
            return Err(errno(libc::EFAULT));
        }
        if !self.far_leaves_by(id, b.port)? {
            return Err(errno(libc::ENODEV));
        }
        let len = usize::try_from(range.end - range.start).map_err(|_| errno(libc::EFAULT))?;
        let bytes = buf.read_at(range.start, len)?;
        Ok((Arc::clone(buf), bytes))
    }

    /// `id` sent `memory` without a copy: the send is done once the card has read it, and on a
    /// connection to another machine once that one has the bytes.
    pub(crate) fn tcp_sent(&mut self, id: u32, binding: u32, memory: Sent, now: Timestamp) -> io::Result<()> {
        let s = self.tcp(id)?;
        let send = s.next_send;
        s.next_send = send.wrapping_add(1);
        if let Some(conn) = self.far_conn(id) {
            self.far_lends(id, conn, send, Some(memory));
            return Ok(());
        }
        let port = self.bindings.get(&binding).map_or(0, |b| b.port);
        let done = self.arrival(now, port, 0);
        self.pend(done, What::Sent { socket: id, send, memory });
        Ok(())
    }

    /// The card needs the memory of send `send` of `socket` no more: reported, with a line if the
    /// bytes of its dma-buf changed.
    pub(super) fn tcp_send_done(&mut self, socket: u32, send: u32, memory: Option<&Sent>) {
        if let Some(Sent { buf, at, bytes }) = memory
            && buf.read_at(*at, bytes.len()).is_ok_and(|now| now != *bytes)
        {
            self.note("send_devmem", format!("send {send}: its bytes at {at} changed before the send was reported done"));
        }
        if let Some(s) = self.tcp.get_mut(&socket) {
            s.done.push_back(send);
            s.copied = false;
        }
    }

    /// `recvmsg(MSG_ERRQUEUE)`: the next run of sends done, else the pending error.
    pub(crate) fn tcp_report(&mut self, id: u32) -> io::Result<TxReport> {
        let s = self.tcp(id)?;
        let Some(first) = s.done.pop_front() else {
            return Err(errno(s.error.take().unwrap_or(libc::EAGAIN)));
        };
        let mut last = first;
        while s.done.pop_front_if(|next| *next == last.wrapping_add(1)).is_some() {
            last = last.wrapping_add(1);
        }
        Ok(TxReport::ZeroCopyDone {
            sends: ZeroCopySends { first, last },
            copied: s.copied,
        })
    }

    /// A zero-copy send of ordinary memory: the loopback copies it and is done at once, and a card
    /// reads it until the other machine has the bytes.
    pub(crate) fn tcp_copied(&mut self, id: u32) -> io::Result<()> {
        let s = self.tcp(id)?;
        if !s.zero_copy {
            return Ok(());
        }
        let send = s.next_send;
        s.next_send = send.wrapping_add(1);
        if let Some(conn) = self.far_conn(id) {
            self.far_lends(id, conn, send, None);
            return Ok(());
        }
        let s = self.tcp(id)?;
        s.done.push_back(send);
        s.copied = true;
        Ok(())
    }

    /// Whether a poll of some IP socket answers more, or less, than its descriptor's would.
    pub(crate) fn shows(&self) -> bool {
        self.udp_shows() || self.far.shows() || self.tcp.values().any(|s| !s.done.is_empty() || s.error.is_some() || s.steered.is_some())
    }

    /// What a poll of `id` for `asked` shows, its Unix socket having shown `revents`: an error for
    /// a report to take, and no bytes while they wait for a free page.
    pub(crate) fn tcp_revents(&mut self, id: u32, revents: i16, asked: i16) -> i16 {
        let revents = self.far_revents(id, revents, asked);
        let starved = self.tcp_starved(id);
        let Some(s) = self.tcp.get(&id) else { return revents };
        let mut shown = revents;
        if !s.done.is_empty() || s.error.is_some() {
            shown |= libc::POLLERR;
        }
        if starved && shown & libc::POLLHUP == 0 {
            shown &= !libc::POLLIN;
        }
        shown
    }

    /// The journal's words for `id`: its two ends.
    pub(crate) fn tcp_name(&self, id: u32) -> String {
        match self.tcp.get(&id).map(|s| (s.local, s.peer)) {
            Some((Some(local), Some(peer))) => format!("tcp {local} {peer}"),
            Some((Some(local), None)) => format!("tcp {local}"),
            _ => String::from("tcp"),
        }
    }
}
