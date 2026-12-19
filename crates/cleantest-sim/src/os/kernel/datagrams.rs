//! `SimKernel`'s answers for UDP sockets and for the message calls every socket shares: the
//! network's for a UDP socket, the Unix socket's own for any other.

use std::{
    format, io,
    os::fd::{BorrowedFd, OwnedFd},
};

use cleantest_machine::Cap;
use worldports::{NetAddr, RecvMeta, RecvMsg, SendFlags, SendMeta, SendMsg, Shutdown, SockOpt, SocketKind};
use worldports_host::{Kernel as _, Linux};

use super::{SimKernel, objects::Object};
use crate::network::errno;
use cleantest_process::kernel as raw;

/// The messages one batch call takes, as the host's does.
const MOST: usize = 32;

/// Expands to `SimKernel`'s `Kernel` rows for the message calls.
macro_rules! message_rows {
    () => {
        #[track_caller]
        fn sendmsg(&self, fd: BorrowedFd<'_>, msg: &SendMsg<'_>) -> io::Result<usize> {
            self.message_sent(fd, msg)
        }
        #[track_caller]
        fn recvmsg(&self, fd: BorrowedFd<'_>, msg: &mut RecvMsg<'_>) -> io::Result<usize> {
            self.message_read(fd, msg)
        }
        #[track_caller]
        fn sendmmsg(&self, fd: BorrowedFd<'_>, msgs: &[SendMsg<'_>]) -> io::Result<usize> {
            datagrams::batch(msgs.iter(), |m| self.message_sent(fd, m))
        }
        #[track_caller]
        fn recvmmsg(&self, fd: BorrowedFd<'_>, msgs: &mut [RecvMsg<'_>]) -> io::Result<usize> {
            datagrams::batch(msgs.iter_mut(), |m| self.message_read(fd, m))
        }
    };
}

pub(super) use message_rows;

/// Makes `call` on each message until one fails: how many went, or the first's error. The error
/// of a later one is the next call's to find.
pub(super) fn batch<M>(msgs: impl Iterator<Item = M>, mut call: impl FnMut(M) -> io::Result<usize>) -> io::Result<usize> {
    let mut n = 0;
    for m in msgs.take(MOST) {
        match call(m) {
            Ok(_) => n += 1,
            Err(e) if n == 0 => return Err(e),
            Err(_) => break,
        }
    }
    Ok(n)
}

impl SimKernel {
    /// The number of the UDP socket `fd` is, if it is one.
    pub(crate) fn udp_of(&self, fd: BorrowedFd<'_>) -> Option<u32> {
        match self.objects().find(fd) {
            Some(Object::Udp(id)) => Some(id),
            _ => None,
        }
    }

    /// `socket(2)` of a UDP socket: the program's end of a Unix pair.
    pub(super) fn datagram_made(&self, v6: bool) -> io::Result<OwnedFd> {
        let (fd, end) = raw::socketpair(SocketKind::Stream)?;
        let id = self.network().udp_new(v6, end);
        self.enter_object(fd, Object::Udp(id), "socket").inspect_err(|_| self.network().udp_closed(id))
    }

    /// `sendmsg(2)`. Of a stream's metadata only a zero-copy flag means anything: the bytes are
    /// copied, as the loopback does.
    pub(crate) fn message_sent(&self, fd: BorrowedFd<'_>, msg: &SendMsg<'_>) -> io::Result<usize> {
        if let Some(id) = self.udp_of(fd) {
            let clock = &self.process().machine.clock;
            let now = clock.now_unobserved();
            let at = (now, clock.wall_at(now));
            return self.network().udp_send(id, msg, at);
        }
        let n = self.stream_sent(fd, msg.bytes, None)?;
        if msg.meta.flags.contains(SendFlags::ZEROCOPY)
            && let Some(id) = self.tcp_of(fd)
        {
            self.network().tcp_copied(id)?;
        }
        Ok(n)
    }

    /// `sendto(2)` on UDP socket `id`.
    pub(crate) fn datagram_sent(&self, fd: BorrowedFd<'_>, bytes: &[u8], to: Option<std::net::SocketAddr>) -> io::Result<usize> {
        let meta = SendMeta { to, ..SendMeta::default() };
        self.message_sent(fd, &SendMsg { bytes, meta })
    }

    /// `recvmsg(2)`.
    pub(crate) fn message_read(&self, fd: BorrowedFd<'_>, msg: &mut RecvMsg<'_>) -> io::Result<usize> {
        if let Some(id) = self.udp_of(fd) {
            return self.network().udp_recv(id, fd, msg);
        }
        let (n, from) = self.stream_read(fd, msg.buf)?;
        msg.meta = RecvMeta {
            len: n,
            from: if let NetAddr::Ip(from) = from { Some(from) } else { None },
            ..RecvMeta::default()
        };
        Ok(n)
    }

    /// The length of the next datagram of the UDP socket `fd`, left in its queue.
    pub(crate) fn datagram_waits(&self, fd: BorrowedFd<'_>) -> io::Result<usize> {
        let id = self.udp_of(fd).ok_or_else(|| errno(libc::ENOTSOCK))?;
        self.network().udp_waiting(id)
    }

    /// `recvfrom(2)` on a UDP socket.
    pub(crate) fn datagram_read(&self, fd: BorrowedFd<'_>, buf: &mut [u8]) -> io::Result<(usize, NetAddr)> {
        let mut msg = RecvMsg::new(buf);
        let n = self.message_read(fd, &mut msg)?;
        Ok((n, msg.meta.from.map_or(NetAddr::Unnamed, NetAddr::Ip)))
    }

    /// `setsockopt(2)` on UDP socket `id`: an option that raises what busy polling may take asks
    /// `CAP_NET_ADMIN`.
    pub(super) fn datagram_set(&self, id: u32, opt: SockOpt) -> io::Result<()> {
        let asks = matches!(opt, SockOpt::PreferBusyPoll(true)) || matches!(opt, SockOpt::BusyPollBudget(n) if n > 0);
        if asks && !self.host().machine.caps().has(Cap::NET_ADMIN) {
            return Err(errno(libc::EPERM));
        }
        let now = self.process().machine.clock.now_unobserved();
        match self.network().udp_set(id, opt, now)? {
            Some(()) => Ok(()),
            None if matches!(opt, SockOpt::NoDelay(_) | SockOpt::KeepAliveInterval(_) | SockOpt::KeepAliveCount(_) | SockOpt::TcpUserTimeout(_)) => Err(errno(libc::EOPNOTSUPP)),
            None => Err(io::Error::new(io::ErrorKind::Unsupported, format!("{opt:?} on a simulated UDP socket"))),
        }
    }

    /// `shutdown(2)`: the descriptor's end too, so a wait on it shows the end.
    pub(crate) fn socket_shut(&self, fd: BorrowedFd<'_>, how: Shutdown) -> io::Result<()> {
        if let Some(id) = self.udp_of(fd) {
            self.network().udp_shutdown(id, how)?;
        }
        if let Some(id) = self.tcp_of(fd) {
            let mut net = self.network();
            // Not the reading side: the pair would refuse what the network still puts into it.
            if how != Shutdown::Read && net.far_pairs(id) {
                Linux.shutdown(fd, Shutdown::Write)?;
            }
            if let Some(shut) = net.far_shut(id, how) {
                return shut;
            }
        }
        Linux.shutdown(fd, how)
    }
}
