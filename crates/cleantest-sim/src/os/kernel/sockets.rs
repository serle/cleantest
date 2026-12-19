//! `SimKernel`'s answers for stream sockets. A Unix socket is a real one, at the world's path,
//! whose name reads back as the program gave it. A TCP socket is a Unix stream socket the
//! world's network stands for: its addresses, its options, a refused connect and the devmem
//! calls are the network's, and the bytes between its two ends are the Unix socket's. Where the
//! other end is on another machine, the Unix socket's peer is the network itself, which is told
//! whenever bytes moved. Any other socket is refused as a kernel built without its family refuses
//! it.

use core::{ffi::c_int, mem::offset_of, ops::Range, time::Duration};
use std::{
    collections::{BTreeMap, VecDeque},
    format, io,
    net::SocketAddr,
    os::fd::{AsFd, AsRawFd as _, BorrowedFd, IntoRawFd as _, OwnedFd},
    path::Path,
    process,
    sync::{Arc, MutexGuard, PoisonError},
    vec,
    vec::Vec,
};

use cleantest_machine::Cap;
use worldports::{DevmemFragment, DevmemTokens, NetAddr, Pid, SockOpt, SocketDomain, SocketKind, TxReport};
use worldports_host::{Kernel as _, Linux};

use super::{SimKernel, objects::Object};
use crate::{
    network::{Dialled, Landing, Sent, errno, fresh_name},
    points::Transfer,
    sched::run,
    site,
    world::UnixListener,
};
use cleantest_process::kernel as raw;

/// The connections a listener's Unix socket queues: more than any test makes, since a full TCP
/// backlog is not modelled.
const BACKLOG: u32 = 4096;
/// The socket option for a pidfd of the other end, which the `libc` crate does not name.
const SO_PEERPIDFD: c_int = 77;

/// Expands to `SimKernel`'s `Kernel` rows for stream sockets, and for the calls an `AF_XDP`
/// socket shares with them.
macro_rules! socket_rows {
    () => {
        #[track_caller]
        fn socket(&self, domain: SocketDomain, kind: SocketKind) -> io::Result<OwnedFd> {
            self.stream_made(domain, kind)
        }
        #[track_caller]
        fn socketpair(&self, kind: SocketKind) -> io::Result<(OwnedFd, OwnedFd)> {
            self.pair_made(kind)
        }
        #[track_caller]
        fn bind(&self, fd: BorrowedFd<'_>, addr: &NetAddr) -> io::Result<()> {
            self.stream_bound(fd, addr)
        }
        #[track_caller]
        fn listen(&self, fd: BorrowedFd<'_>, backlog: u32) -> io::Result<()> {
            self.stream_listens(fd, backlog)
        }
        #[track_caller]
        fn accept4(&self, fd: BorrowedFd<'_>) -> io::Result<(OwnedFd, NetAddr)> {
            self.stream_accepted(fd)
        }
        #[track_caller]
        fn connect(&self, fd: BorrowedFd<'_>, addr: &NetAddr) -> io::Result<()> {
            self.stream_connected(fd, addr)
        }
        #[track_caller]
        fn sendto(&self, fd: BorrowedFd<'_>, buf: &[u8], to: Option<SocketAddr>) -> io::Result<usize> {
            self.stream_sent(fd, buf, to)
        }
        #[track_caller]
        fn recvfrom(&self, fd: BorrowedFd<'_>, buf: &mut [u8]) -> io::Result<(usize, NetAddr)> {
            self.stream_read(fd, buf)
        }
        #[track_caller]
        fn shutdown(&self, fd: BorrowedFd<'_>, how: Shutdown) -> io::Result<()> {
            self.socket_shut(fd, how)
        }
        #[track_caller]
        fn getsockname(&self, fd: BorrowedFd<'_>) -> io::Result<NetAddr> {
            self.stream_local(fd)
        }
        #[track_caller]
        fn getpeername(&self, fd: BorrowedFd<'_>) -> io::Result<NetAddr> {
            self.stream_peer(fd)
        }
        #[track_caller]
        fn setsockopt(&self, fd: BorrowedFd<'_>, opt: SockOpt) -> io::Result<()> {
            self.stream_set(fd, opt)
        }
        #[track_caller]
        fn getsockopt(&self, fd: BorrowedFd<'_>, level: c_int, name: c_int, value: &mut [u8]) -> io::Result<usize> {
            self.stream_option(fd, level, name, value)
        }
        #[track_caller]
        fn recv_errqueue(&self, fd: BorrowedFd<'_>) -> io::Result<TxReport> {
            self.stream_report(fd)
        }
        #[track_caller]
        unsafe fn send_devmem(&self, fd: BorrowedFd<'_>, binding: u32, range: Range<u64>) -> io::Result<usize> {
            self.devmem_sent(fd, binding, &range)
        }
        #[track_caller]
        fn recv_devmem(&self, fd: BorrowedFd<'_>, buf: &mut [u8], fragments: &mut Vec<DevmemFragment>) -> io::Result<usize> {
            self.devmem_read(fd, buf, fragments)
        }
        #[track_caller]
        unsafe fn devmem_dontneed(&self, fd: BorrowedFd<'_>, tokens: &[DevmemTokens]) -> io::Result<usize> {
            self.devmem_given_back(fd, tokens)
        }
    };
}

pub(super) use socket_rows;

/// Writes `v` into an option's room: the length written, cut to the room as the kernel cuts it.
fn put(v: &[u8], value: &mut [u8]) -> usize {
    let n = v.len().min(value.len());
    value[..n].copy_from_slice(&v[..n]);
    n
}

/// Refuses bytes that do not land in ordinary memory, where a plain receive looks for them.
fn copied_only(landing: &Landing) -> io::Result<()> {
    match landing {
        Landing::Copied => Ok(()),
        Landing::Starved => Err(errno(libc::EAGAIN)),
        Landing::DmaBuf(_) => Err(errno(libc::EFAULT)),
    }
}

/// Whether an accept on `fd` answers at once, with a connection or an error.
fn ready_to_accept(fd: BorrowedFd<'_>) -> io::Result<bool> {
    let mut one = [libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    }];
    raw::poll(&mut one, Some(Duration::ZERO)).map(|n| n > 0)
}

impl SimKernel {
    /// The number of the TCP socket `fd` is, if it is one.
    pub(crate) fn tcp_of(&self, fd: BorrowedFd<'_>) -> Option<u32> {
        match self.objects().find(fd) {
            Some(Object::Tcp(id)) => Some(id),
            _ => None,
        }
    }

    /// `socket(2)`: a Unix socket, or a TCP one over a Unix stream.
    pub(super) fn stream_made(&self, domain: SocketDomain, kind: SocketKind) -> io::Result<OwnedFd> {
        let v6 = match (domain, kind) {
            (SocketDomain::Unix, _) => return raw::socket(domain, kind).map(|s| self.hold(s, "socket")),
            (SocketDomain::Inet, SocketKind::Stream) => false,
            (SocketDomain::Inet6, SocketKind::Stream) => true,
            (SocketDomain::Inet, SocketKind::Datagram) => return self.datagram_made(false),
            (SocketDomain::Inet6, SocketKind::Datagram) => return self.datagram_made(true),
            _ => return Err(errno(libc::EAFNOSUPPORT)),
        };
        let fd = raw::socket(SocketDomain::Unix, SocketKind::Stream)?;
        let id = self.network().tcp_new(v6);
        self.tcp_entered(fd, id)
    }

    /// `fd` entered as TCP socket `id`, which ends if it cannot be.
    fn tcp_entered(&self, fd: OwnedFd, id: u32) -> io::Result<OwnedFd> {
        self.enter_object(fd, Object::Tcp(id), "socket").inspect_err(|_| self.network().tcp_closed(id))
    }

    /// The names of the Unix socket `fd`: its own path and its peer's.
    fn unix_names(&self, fd: BorrowedFd<'_>) -> (Option<Arc<Path>>, Option<Arc<Path>>) {
        match self.objects().find(fd) {
            Some(Object::Unix { local, peer, .. }) => (local, peer),
            _ => (None, None),
        }
    }

    pub(super) fn stream_bound(&self, fd: BorrowedFd<'_>, addr: &NetAddr) -> io::Result<()> {
        if let (Some(id), NetAddr::Ip(at)) = (self.udp_of(fd), addr) {
            return self.network().udp_bind(id, *at);
        }
        match (self.tcp_of(fd), addr) {
            (Some(id), NetAddr::Ip(at)) => self.network().tcp_bind(id, *at),
            (Some(_), _) => Err(errno(libc::EAFNOSUPPORT)),
            (None, NetAddr::Unix(path)) => {
                let (_dir, at) = self.address(path)?;
                raw::bind(fd, &NetAddr::Unix(at))?;
                let local = Some(Arc::from(path.as_path()));
                self.objects().name_held(fd, Object::Unix { local, peer: None, with: None })
            }
            (None, other) => raw::bind(fd, other),
        }
    }

    pub(super) fn stream_listens(&self, fd: BorrowedFd<'_>, backlog: u32) -> io::Result<()> {
        let Some(id) = self.tcp_of(fd) else {
            raw::listen(fd, backlog)?;
            if let (Some(local), _) = self.unix_names(fd) {
                let listening = UnixListener {
                    listener: self.process().state().getpid(),
                    dialled: VecDeque::new(),
                };
                self.listeners().insert(local, listening);
            }
            return Ok(());
        };
        let name = fresh_name();
        self.network().tcp_listen(id, name.clone(), backlog)?;
        raw::bind(fd, &NetAddr::UnixAbstract(name))?;
        raw::listen(fd, BACKLOG)
    }

    pub(super) fn stream_accepted(&self, fd: BorrowedFd<'_>) -> io::Result<(OwnedFd, NetAddr)> {
        let Some(listener) = self.tcp_of(fd) else {
            let (made, peer) = raw::accept4(fd)?;
            let made = self.hold(made, "socket");
            if let (Some(local), _) = self.unix_names(fd) {
                // One from a process of another kind is told by the kernel itself.
                let ours = self.real_peer(made.as_fd()).is_some_and(|pid| pid == process::id());
                let with = ours.then(|| self.listeners().get_mut(&local)?.dialled.pop_front()).flatten();
                let named = Object::Unix { local: Some(local), peer: None, with };
                self.objects().name_held(made.as_fd(), named)?;
            }
            return Ok((made, peer));
        };
        // Under the network's lock, so the ends taken are those of the connection taken.
        let mut net = self.network();
        let (made, _) = raw::accept4(fd)?;
        let (id, peer) = net.tcp_accepted(listener)?;
        drop(net);
        self.tcp_entered(made, id).map(|fd| (fd, NetAddr::Ip(peer)))
    }

    /// As [`stream_accepted`](Self::stream_accepted), for a ring's fixed-file table: no descriptor
    /// of the program's, so none of the machine's record. It never waits.
    pub(crate) fn connection_taken(&self, fd: BorrowedFd<'_>) -> io::Result<OwnedFd> {
        if ready_to_accept(fd)? {
            let (made, _) = self.stream_accepted(fd)?;
            self.fds().remove(&made.as_raw_fd());
            return Ok(made);
        }
        Err(errno(libc::EAGAIN))
    }

    /// The error a dial of the TCP socket `fd` ended with, taken.
    pub(crate) fn tcp_failed_with(&self, fd: BorrowedFd<'_>) -> Option<i32> {
        let id = self.tcp_of(fd)?;
        self.network().tcp_error(id).ok().filter(|e| *e != 0)
    }

    pub(crate) fn stream_connected(&self, fd: BorrowedFd<'_>, addr: &NetAddr) -> io::Result<()> {
        if let (Some(id), NetAddr::Ip(at)) = (self.udp_of(fd), addr) {
            return self.network().udp_connect(id, *at);
        }
        match (self.tcp_of(fd), addr) {
            (Some(id), NetAddr::Ip(at)) => {
                let mut net = self.network();
                match net.tcp_dial(id, *at)? {
                    Dialled::Refused => Err(errno(libc::EINPROGRESS)),
                    Dialled::Far(pair) => net.tcp_dial_far(id, pair, fd),
                    Dialled::Up => Ok(()),
                    Dialled::Listener(name) => raw::connect(fd, &NetAddr::UnixAbstract(name.clone())).map_err(|e| {
                        net.tcp_dial_failed(id, &name, e.raw_os_error().unwrap_or(libc::ETIMEDOUT));
                        errno(libc::EINPROGRESS)
                    }),
                }
            }
            (Some(_), _) => Err(errno(libc::EAFNOSUPPORT)),
            (None, NetAddr::Unix(path)) => {
                let (_dir, at) = self.address(path)?;
                raw::connect(fd, &NetAddr::Unix(at))?;
                let (local, _) = self.unix_names(fd);
                let own = self.process().state().getpid();
                let with = self.listeners().get_mut(path.as_path()).map(|at| {
                    at.dialled.push_back(own);
                    at.listener
                });
                self.objects().name_held(
                    fd,
                    Object::Unix {
                        local,
                        peer: Some(Arc::from(path.as_path())),
                        with,
                    },
                )
            }
            (None, other) => raw::connect(fd, other),
        }
    }

    pub(super) fn stream_local(&self, fd: BorrowedFd<'_>) -> io::Result<NetAddr> {
        if let Some(id) = self.tcp_of(fd) {
            return self.network().tcp_local(id).map(NetAddr::Ip);
        }
        if let Some(id) = self.udp_of(fd) {
            return self.network().udp_local(id).map(NetAddr::Ip);
        }
        match self.unix_names(fd) {
            (Some(local), _) => Ok(NetAddr::Unix(local.to_path_buf())),
            _ => Linux.getsockname(fd),
        }
    }

    pub(super) fn stream_peer(&self, fd: BorrowedFd<'_>) -> io::Result<NetAddr> {
        if let Some(id) = self.tcp_of(fd) {
            return self.network().tcp_peer(id).map(NetAddr::Ip);
        }
        if let Some(id) = self.udp_of(fd) {
            return self.network().udp_peer(id).map(NetAddr::Ip);
        }
        match self.unix_names(fd) {
            (_, Some(peer)) => Ok(NetAddr::Unix(peer.to_path_buf())),
            _ => Linux.getpeername(fd),
        }
    }

    /// `sendto(2)`: an `AF_XDP` socket's transmit kick, or bytes for a stream's peer.
    pub(super) fn stream_sent(&self, fd: BorrowedFd<'_>, buf: &[u8], to: Option<SocketAddr>) -> io::Result<usize> {
        match self.objects().find(fd) {
            Some(Object::Xsk(socket)) => {
                let now = self.process().machine.clock.now_unobserved();
                return self.network().xsk_kick_tx(socket, now).map(|()| 0);
            }
            Some(Object::Tcp(id)) => {
                let mut net = self.network();
                if net.far_may_send(id)? {
                    let sent = Linux.sendto(fd, buf, None);
                    net.far_look(id);
                    return sent;
                }
                net.tcp_failed(id)?;
            }
            Some(Object::Udp(_)) => return self.datagram_sent(fd, buf, to),
            _ => {}
        }
        Linux.sendto(fd, buf, to)
    }

    /// `recvfrom(2)`: an `AF_XDP` socket's receive kick, or a stream's bytes; `EFAULT` for bytes
    /// that landed in a dma-buf, which only a devmem receive takes.
    pub(super) fn stream_read(&self, fd: BorrowedFd<'_>, buf: &mut [u8]) -> io::Result<(usize, NetAddr)> {
        match self.objects().find(fd) {
            Some(Object::Xsk(socket)) => return self.network().xsk_kick_rx(socket).map(|()| (0, NetAddr::Unnamed)),
            Some(Object::Udp(_)) => return self.datagram_read(fd, buf),
            Some(Object::Tcp(id)) => {
                let mut net = self.network();
                if net.is_far(id) {
                    if buf.is_empty() {
                        return Ok((0, NetAddr::Unnamed));
                    }
                    if raw::waiting(fd).is_ok_and(|n| n > 0) {
                        copied_only(&net.tcp_landing(id, buf.len())?)?;
                    }
                    let read = Linux.recvfrom(fd, buf).map(|(n, _)| n);
                    return net.far_read(id, read).map(|n| (n, NetAddr::Unnamed));
                }
                net.tcp_failed(id)?;
                let landing = net.tcp_landing(id, buf.len())?;
                drop(net);
                if !matches!(landing, Landing::Copied) && raw::waiting(fd)? > 0 {
                    copied_only(&landing)?;
                }
            }
            _ => {}
        }
        Linux.recvfrom(fd, buf)
    }

    /// `setsockopt(2)`. Of a TCP socket's options the model keeps those that change an answer
    /// (`SO_REUSEADDR`, `SO_ZEROCOPY`) or when a connection to another machine ends, and takes those
    /// that change only other times or a header; the buffer sizes are the Unix socket's.
    pub(super) fn stream_set(&self, fd: BorrowedFd<'_>, opt: SockOpt) -> io::Result<()> {
        if let Some(id) = self.udp_of(fd) {
            return self.datagram_set(id, opt);
        }
        let Some(id) = self.tcp_of(fd) else { return Linux.setsockopt(fd, opt) };
        match opt {
            SockOpt::ZeroCopy(on) => self.network().tcp_zero_copy(id, on),
            SockOpt::ReuseAddr(on) => self.network().tcp_reuse(id, on),
            SockOpt::RecvBuffer(_) | SockOpt::SendBuffer(_) => Linux.setsockopt(fd, opt),
            SockOpt::PreferBusyPoll(true) if !self.host().machine.caps().has(Cap::NET_ADMIN) => Err(errno(libc::EPERM)),
            SockOpt::BusyPollBudget(n) if n > 0 && !self.host().machine.caps().has(Cap::NET_ADMIN) => Err(errno(libc::EPERM)),
            SockOpt::KeepAlive(_) | SockOpt::KeepAliveInterval(_) | SockOpt::KeepAliveCount(_) | SockOpt::TcpUserTimeout(_) => self.network().tcp_timing(id, opt),
            SockOpt::NoDelay(_) | SockOpt::BusyPoll(_) | SockOpt::PreferBusyPoll(_) | SockOpt::BusyPollBudget(_) | SockOpt::Tos(_) | SockOpt::Ttl(_) => Ok(()),
            SockOpt::UdpSegment(_) | SockOpt::UdpGro(_) => Err(errno(libc::ENOPROTOOPT)),
            other => Err(io::Error::new(io::ErrorKind::Unsupported, format!("{other:?} on a simulated TCP socket"))),
        }
    }

    /// `getsockopt(2)`: the network's answers for an `AF_XDP` or a TCP socket.
    pub(super) fn stream_option(&self, fd: BorrowedFd<'_>, level: c_int, name: c_int, value: &mut [u8]) -> io::Result<usize> {
        /// `SO_DOMAIN`.
        const DOMAIN: c_int = 39;
        match self.objects().find(fd) {
            Some(Object::Xsk(socket)) if level == libc::SOL_XDP => self.network().xsk_option(socket, name, value),
            Some(Object::Tcp(id)) => match (level, name) {
                (libc::SOL_SOCKET, libc::SO_ERROR) => Ok(put(&self.network().tcp_error(id)?.to_ne_bytes(), value)),
                // A network connection records no peer: no process, and the user and group -1.
                (libc::SOL_SOCKET, libc::SO_PEERCRED) => Ok(put([[0; 4], [0xff; 4], [0xff; 4]].as_flattened(), value)),
                (libc::SOL_SOCKET, DOMAIN) => Ok(put(&self.network().tcp_domain(id)?.to_ne_bytes(), value)),
                (libc::IPPROTO_TCP, libc::TCP_INFO) => {
                    let mut info = vec![0; size_of::<libc::tcp_info>()];
                    info[offset_of!(libc::tcp_info, tcpi_state)] = self.network().tcp_state(id)?;
                    Ok(put(&info, value))
                }
                _ => Linux.getsockopt(fd, level, name, value),
            },
            Some(Object::Udp(id)) => {
                let is = match (level, name) {
                    (libc::SOL_SOCKET, libc::SO_ERROR) => self.network().udp_error(id)?,
                    (libc::SOL_SOCKET, libc::SO_TYPE) => libc::SOCK_DGRAM,
                    (libc::SOL_SOCKET, DOMAIN) => self.network().udp_domain(id)?,
                    (libc::SOL_SOCKET, libc::SO_RCVBUF) => self.network().udp_room(id)?,
                    (libc::SOL_SOCKET, libc::SO_PEERCRED) => return Ok(put([[0; 4], [0xff; 4], [0xff; 4]].as_flattened(), value)),
                    (libc::IPPROTO_TCP, _) => return Err(errno(libc::EOPNOTSUPP)),
                    _ => return Linux.getsockopt(fd, level, name, value),
                };
                Ok(put(&is.to_ne_bytes(), value))
            }
            _ if (level, name) == (libc::SOL_SOCKET, libc::SO_PEERCRED) => self.peer(fd, value),
            _ if (level, name) == (libc::SOL_SOCKET, SO_PEERPIDFD) => self.peer_pidfd(fd, value),
            _ => Linux.getsockopt(fd, level, name, value),
        }
    }

    /// `SO_PEERCRED`: the process that the kernel recorded, by its PID in the world, run by the
    /// world's user or by the one a `user:` fault says.
    fn peer(&self, fd: BorrowedFd<'_>, value: &mut [u8]) -> io::Result<usize> {
        let mut real = [0; size_of::<libc::ucred>()];
        Linux.getsockopt(fd, libc::SOL_SOCKET, libc::SO_PEERCRED, &mut real)?;
        let ([pid, uid, gid], []) = real.as_chunks::<4>() else {
            unreachable!("a `ucred` is three numbers of 32 bits")
        };
        let process = self.process();
        let known = self.unix_peer(fd).or_else(|| process.model_pid(u32::from_ne_bytes(*pid)));
        let pid = known.map_or([0; 4], |p| p.as_raw().to_ne_bytes());
        let since = process.machine.since_run_began();
        let said = process.machine.faults.fire_transfer(&process.name, "net.peer_credentials", site::current(), None, since);
        let uid = match said {
            Some(Transfer::User(user)) => user.to_ne_bytes(),
            _ if *uid == Linux.geteuid().to_ne_bytes() => self.host().uid().to_ne_bytes(),
            _ => *uid,
        };
        Ok(put([pid, uid, *gid].as_flattened(), value))
    }

    /// `SO_PEERPIDFD`: a new pidfd of the process at the other end.
    fn peer_pidfd(&self, fd: BorrowedFd<'_>, value: &mut [u8]) -> io::Result<usize> {
        match self.unix_peer(fd).and_then(|pid| self.resident(pid.as_raw())) {
            Some(resident) => Ok(put(&self.pidfd_of(&resident)?.into_raw_fd().to_ne_bytes(), value)),
            None => Linux.getsockopt(fd, libc::SOL_SOCKET, SO_PEERPIDFD, value),
        }
    }

    fn listeners(&self) -> MutexGuard<'_, BTreeMap<Arc<Path>, UnixListener>> {
        self.process().machine.listeners.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn pairs(&self) -> MutexGuard<'_, BTreeMap<u64, Pid>> {
        self.process().machine.pairs.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The process of this machine's at the other end of the Unix socket `fd`.
    fn unix_peer(&self, fd: BorrowedFd<'_>) -> Option<Pid> {
        match self.objects().find(fd) {
            Some(Object::Unix { with, .. }) => with,
            _ => self.pairs().get(&raw::fstat(fd).ok()?.id.ino).copied(),
        }
    }

    /// The real PID the kernel recorded for the other end of `fd`.
    fn real_peer(&self, fd: BorrowedFd<'_>) -> Option<u32> {
        let mut real = [0; size_of::<libc::ucred>()];
        Linux.getsockopt(fd, libc::SOL_SOCKET, libc::SO_PEERCRED, &mut real).ok()?;
        real.first_chunk().map(|pid| u32::from_ne_bytes(*pid))
    }

    /// `socketpair(2)`: each end's other is the process that made the pair, whoever holds it.
    pub(super) fn pair_made(&self, kind: SocketKind) -> io::Result<(OwnedFd, OwnedFd)> {
        let (a, b) = raw::socketpair(kind)?;
        let ends = (self.hold(a, "socket"), self.hold(b, "socket"));
        if run::simulated() {
            let maker = self.process().state().getpid();
            for end in [&ends.0, &ends.1] {
                // By number, with no duplicate kept: one would hold the stream open.
                let number = raw::fstat(end.as_fd())?.id.ino;
                self.pairs().insert(number, maker);
            }
        }
        Ok(ends)
    }

    /// `recvmsg(MSG_ERRQUEUE)`: a Unix socket has no error queue.
    pub(super) fn stream_report(&self, fd: BorrowedFd<'_>) -> io::Result<TxReport> {
        if let Some(id) = self.udp_of(fd) {
            return self.network().udp_report(id);
        }
        let id = self.tcp_of(fd).ok_or_else(|| errno(libc::EINVAL))?;
        self.network().tcp_report(id)
    }

    /// `SO_DEVMEM_DONTNEED`.
    pub(super) fn devmem_given_back(&self, fd: BorrowedFd<'_>, tokens: &[DevmemTokens]) -> io::Result<usize> {
        let id = self.tcp_of(fd).ok_or_else(|| errno(libc::ENOPROTOOPT))?;
        self.network().tcp_dontneed(id, tokens)
    }

    /// `sendmsg(MSG_ZEROCOPY)` of a dma-buf's range: the bytes as they are now, taken by the
    /// stream, and reported done once the port's latency has passed, or once another machine has them.
    pub(super) fn devmem_sent(&self, fd: BorrowedFd<'_>, binding: u32, range: &Range<u64>) -> io::Result<usize> {
        if range.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "an empty devmem range"));
        }
        let id = self.tcp_of(fd).ok_or_else(|| errno(libc::EINVAL))?;
        let now = self.process().machine.clock.now_unobserved();
        let mut net = self.network();
        net.far_may_send(id)?;
        net.tcp_failed(id)?;
        let (buf, mut bytes) = net.tcp_devmem_bytes(id, binding, range)?;
        let n = Linux.sendto(fd, &bytes, None)?;
        net.far_look(id);
        bytes.truncate(n);
        net.tcp_sent(id, binding, Sent { buf, at: range.start, bytes }, now)?;
        Ok(n)
    }

    /// `recvmsg(MSG_SOCK_DEVMEM)`: the stream's next bytes, in the dma-buf their queue is bound
    /// to, or copied into `buf`.
    pub(super) fn devmem_read(&self, fd: BorrowedFd<'_>, buf: &mut [u8], fragments: &mut Vec<DevmemFragment>) -> io::Result<usize> {
        let id = self.tcp_of(fd).ok_or_else(|| errno(libc::EINVAL))?;
        // One lock from the look to the landing, so no other receive takes the same pages.
        let mut net = self.network();
        if net.is_far(id) && !raw::waiting(fd).is_ok_and(|n| n > 0) {
            return net.far_read(id, Ok(0));
        }
        net.tcp_failed(id)?;
        // Not a devmem binding's page (Linux 7.0, `tcp_recvmsg_dmabuf`).
        if net.tcp_lands_in_a_ring(id)? && raw::waiting(fd)? > 0 {
            return Err(errno(libc::ENODEV));
        }
        match net.tcp_landing(id, buf.len())? {
            Landing::Copied => {
                let (n, _) = Linux.recvfrom(fd, buf)?;
                net.far_look(id);
                if n > 0 {
                    fragments.push(DevmemFragment::Linear {
                        len: u32::try_from(n).unwrap_or(u32::MAX),
                    });
                }
                Ok(n)
            }
            Landing::DmaBuf(room) => {
                let mut bytes = vec![0; room];
                let (n, _) = Linux.recvfrom(fd, &mut bytes)?;
                net.far_look(id);
                net.tcp_land(id, &bytes[..n], fragments)?;
                Ok(n)
            }
            Landing::Starved if raw::waiting(fd)? == 0 => Ok(0),
            Landing::Starved => Err(errno(libc::EAGAIN)),
        }
    }

    /// A ring's zero-copy receive from the TCP socket `fd` into the area of `binding`, whose
    /// refill ring holds `refill`: each piece's place and length, at most `most` of them; none at
    /// the stream's end.
    pub(crate) fn zcrx_read(&self, fd: BorrowedFd<'_>, binding: u32, refill: &mut Vec<u64>, most: usize) -> io::Result<Vec<(u64, u32)>> {
        let id = self.tcp_of(fd).ok_or_else(|| errno(libc::EPROTONOSUPPORT))?;
        // One lock from the look to the landing, as a devmem receive.
        let mut net = self.network();
        if net.is_far(id) && !raw::waiting(fd).is_ok_and(|n| n > 0) {
            return net.far_read(id, Ok(0)).map(|_| Vec::new());
        }
        net.tcp_failed(id)?;
        if raw::waiting(fd)? == 0 {
            return Ok(Vec::new());
        }
        let pages = net.zcrx_room(id, binding, refill)?;
        if most == 0 {
            // No room in the completion queue for a piece, whose bytes stay unread (Linux 7.0,
            // `io_zcrx_recv_frag`).
            return Err(errno(libc::ENOSPC));
        }
        let mut bytes = vec![0; pages.min(most) * 4096];
        let (n, _) = Linux.recvfrom(fd, &mut bytes)?;
        net.far_look(id);
        net.zcrx_landed(binding, &bytes[..n])
    }

    /// A ring moved bytes of `fd` as it does a file's: what that leaves to do, if it is a TCP socket.
    pub(crate) fn bytes_moved(&self, fd: BorrowedFd<'_>) {
        if let Some(id) = self.tcp_of(fd) {
            self.network().far_look(id);
        }
    }

    /// Whether the TCP socket `fd` waits for another machine's answer to its dial.
    pub(crate) fn dials(&self, fd: BorrowedFd<'_>) -> bool {
        self.tcp_of(fd).is_some_and(|id| self.network().far_dials(id))
    }

    /// Whether the TCP socket `fd` has bytes its card has no page for.
    pub(crate) fn starves(&self, fd: BorrowedFd<'_>) -> bool {
        self.tcp_of(fd).is_some_and(|id| self.network().tcp_starved(id))
    }

    /// What a poll of one descriptor shows, its `poll` having answered `p`.
    pub(crate) fn shown(&self, p: libc::pollfd) -> i16 {
        let mut one = [p];
        self.polled(&mut one, 1);
        one[0].revents
    }

    /// How many of the descriptors a ring waits on are ready now: one that dials another machine is
    /// not, whatever its pair says. The ring itself knows which of its receives wait for a page.
    pub(crate) fn ready_now(&self, fds: &mut [libc::pollfd]) -> usize {
        let n = raw::poll(fds, Some(Duration::ZERO)).unwrap_or(0);
        if n == 0 || !self.network().far_shows() {
            return n;
        }
        let ready = |p: &&libc::pollfd| match self.objects().find_number(&format!("{}", p.fd)) {
            Some(Object::Tcp(id)) => self.network().far_revents(id, p.revents, p.events) != 0,
            _ => p.revents != 0,
        };
        fds.iter().filter(ready).count()
    }

    /// Makes `fds`, as `ppoll` left them, say what the simulated IP sockets among them would;
    /// how many are ready, and whether one waits for its card.
    pub(crate) fn polled(&self, fds: &mut [libc::pollfd], ready: usize) -> (usize, bool) {
        if !self.network().shows() {
            return (ready, false);
        }
        let mut hidden = false;
        for p in &mut *fds {
            let shown = match self.objects().find_number(&format!("{}", p.fd)) {
                Some(Object::Tcp(id)) => self.network().tcp_revents(id, p.revents, p.events),
                Some(Object::Udp(id)) => self.network().udp_revents(id, p.revents, p.events),
                _ => continue,
            };
            hidden |= p.revents & !shown != 0;
            p.revents = shown;
        }
        (fds.iter().filter(|p| p.revents != 0).count(), hidden)
    }
}
