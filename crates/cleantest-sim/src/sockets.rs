//! `SimNet`: a test world's sockets. The stream and sequenced-packet sockets and the descriptors
//! passed over them are `Host`'s own typed calls (`LibcNet`) over [`SimKernel`], where faults
//! fire, the journal is written and a socket's path is the world's; a driver's facts are
//! answered from the host model. A call that takes a deadline waits here, on the world's clock.
//! `AF_XDP` sockets, the queue facts, a dma-buf's bindings, UDP and a TCP connection's addresses are
//! the simulated network's, over the same typed calls. Every other call of `Net` answers
//! `Unsupported`.

use core::{fmt, ops::Range, ptr::NonNull, time::Duration};
use std::{
    format, io,
    net::SocketAddr,
    os::fd::{AsFd, AsRawFd, BorrowedFd},
    path::Path,
    string::String,
    vec::Vec,
};

use worldports::{
    AsDescriptor, AsSocket, DevlinkHandle, DevlinkInfo, DevlinkPort, DevmemBinding, DevmemFragment, DevmemTokens, DmaBuf, EswitchMode, EthtoolDrvInfo, EthtoolFeature, EthtoolRings, HandBackError,
    Interest, IpFamily, Mapped, Net, NetAddr, NetdevQueue, Never, PeerCredentials, QueueBindings, QueueType, Readiness, RecvMsg, SendMsg, Shutdown, SockInfo, SockOpt, SocketView, Timestamp, TxReport,
    XdpBind, XdpCaps, XdpOptions, XdpStatistics, XdpUmemConfig,
};
use worldports_host::{
    HostDescriptor, LibcNet, LibcPhc, LibcReceivedFd, LibcReceivedSocket, LibcTcpListener, LibcTcpStream, LibcUdpSocket, LibcUnixSeqpacket, LibcUnixSeqpacketListener, LibcUnixStream,
    LibcUnixStreamListener, LibcXdpUmem,
};

use crate::{
    SimClock,
    alloc_depth::WorldCall,
    network::{SimXdpRx, SimXdpTx},
    os::{Call, SimKernel, SimOs, announce, begin_call, fd_name, poll_events},
    sched::run,
};

/// The typed calls under a test world's `Net`: `Host`'s, over the world's kernel.
type Inner = LibcNet<SimClock, SimKernel>;

/// How long a Unix connect to a full backlog waits before it tries again.
const BACKLOG_RETRY: Duration = Duration::from_millis(1);

/// A descriptor named in a call, as the inner typed calls read it: the same descriptor.
struct Named<'a>(HostDescriptor<'a>);
impl AsDescriptor<Inner> for Named<'_> {
    #[inline]
    fn as_descriptor(&self) -> HostDescriptor<'_> {
        self.0
    }
}

impl AsSocket<Inner> for Named<'_> {}

/// A test's sockets: the Unix sequenced-packet ones real, every call journaled and every call a
/// point a fault may fire on.
#[derive(Clone)]
pub struct SimNet {
    inner: Inner,
    os: SimOs,
}

impl fmt::Debug for SimNet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimNet").finish_non_exhaustive()
    }
}

impl SimNet {
    pub(crate) fn new(os: SimOs) -> Self {
        Self {
            inner: LibcNet::with_kernel(os.clock().clone(), os.kernel().clone()),
            os,
        }
    }
    /// Begins a call on the simulated network.
    fn on_network(&self) -> OnNetwork<'_> {
        OnNetwork {
            kernel: self.os.kernel(),
            _call: begin_call(),
        }
    }
    /// Waits until `fd` is ready for `interest` or `deadline` has passed on the world's clock.
    /// The call that follows looks once more either way, so the answer here is not kept.
    fn ready(&self, fd: BorrowedFd<'_>, interest: Interest, deadline: Timestamp) -> io::Result<()> {
        let _world = WorldCall::enter();
        let mut fds = [libc::pollfd {
            fd: fd.as_raw_fd(),
            events: poll_events(interest),
            revents: 0,
        }];
        self.os.ppoll(&mut fds, Some(deadline)).map(drop)
    }
    /// Begins a call on socket `s`, journaled by its name and `more`.
    fn on_socket(&self, entry: &'static str, s: HostDescriptor<'_>, more: impl FnOnce() -> String) -> OnNetwork<'_> {
        let _call = announce(entry, || format!("{}{}", self.socket_name(s), more()));
        OnNetwork { kernel: self.os.kernel(), _call }
    }
    /// The journal's name of socket `s`: a TCP one by its ends, any other as a socket.
    fn socket_name(&self, s: HostDescriptor<'_>) -> String {
        let kernel = self.os.kernel();
        match s.fd().ok().and_then(|fd| kernel.tcp_of(fd)) {
            Some(id) => kernel.network().tcp_name(id),
            None => match s.fd().ok().and_then(|fd| kernel.udp_of(fd)) {
                Some(id) => kernel.network().udp_name(id),
                None => String::from("socket"),
            },
        }
    }
    /// Repeats `connect` while it finds the listener's backlog full, until `deadline`.
    fn retried<T>(&self, deadline: Timestamp, mut connect: impl FnMut() -> io::Result<Option<T>>) -> io::Result<Option<T>> {
        loop {
            let now = Net::now(self);
            if let Some(s) = connect()? {
                return Ok(Some(s));
            }
            if now >= deadline {
                return Ok(None);
            }
            let _world = WorldCall::enter();
            let next = now.checked_add(BACKLOG_RETRY).map_or(deadline, |t| t.min(deadline));
            self.os.ppoll(&mut [], Some(next))?;
        }
    }
}

/// A call that may find nothing yet: a spin point of a scheduled run when it does.
fn looked<T>(entry: &'static str, look: impl FnOnce() -> io::Result<Option<T>>) -> io::Result<Option<T>> {
    run::look(entry, || look().transpose()).transpose()
}

/// A call on the simulated network: guarded as every call, and at its end the journal is told
/// what happened on the wire before it.
struct OnNetwork<'a> {
    kernel: &'a SimKernel,
    _call: Call,
}
impl Drop for OnNetwork<'_> {
    fn drop(&mut self) {
        let _world = WorldCall::enter();
        self.kernel.tell_network();
    }
}

/// A journal line's message sent with descriptors: `1 fd [/memfd:orders (deleted)] len=2`.
fn sent(fds: &[&(dyn AsDescriptor<SimNet> + Sync)], bytes: &[u8]) -> String {
    let names: Vec<String> = fds.iter().map(|f| f.as_descriptor().fd().map_or_else(|_| String::new(), fd_name)).collect();
    format!("{} fd [{}] len={}", fds.len(), names.join(", "), bytes.len())
}

/// Every call served is the inner typed call, first announcing its journal detail where the
/// typed call's own text gives a descriptor's number, and guarded so a body that unwinds leaves
/// no call open. A call with a deadline waits for the socket on the world's clock, then is the
/// call without one.
impl Net for SimNet {
    type TcpStream = LibcTcpStream<SimKernel>;
    type TcpListener = LibcTcpListener<SimKernel>;
    type UdpSocket = LibcUdpSocket<SimKernel>;
    type UnixStream = LibcUnixStream<SimKernel>;
    type UnixStreamListener = LibcUnixStreamListener<SimKernel>;
    type UnixSeqpacket = LibcUnixSeqpacket<SimKernel>;
    type UnixSeqpacketListener = LibcUnixSeqpacketListener<SimKernel>;
    type ReceivedFd = LibcReceivedFd<SimKernel>;
    type ReceivedSocket = LibcReceivedSocket<SimKernel>;
    type Phc = LibcPhc<SimKernel>;
    type Lookup = Never;
    type XdpUmem = LibcXdpUmem<SimKernel>;
    type XdpRx = SimXdpRx;
    type XdpTx = SimXdpTx;

    #[track_caller]
    fn tcp_listen(&self, addr: SocketAddr, backlog: u32, opts: &[SockOpt]) -> io::Result<Self::TcpListener> {
        let _call = self.on_network();
        self.inner.tcp_listen(addr, backlog, opts)
    }
    #[track_caller]
    fn tcp_accept(&self, l: &Self::TcpListener) -> io::Result<Option<(Self::TcpStream, NetAddr)>> {
        let _call = self.on_socket("net.tcp_accept", AsDescriptor::<Inner>::as_descriptor(l), String::new);
        looked("net.tcp_accept", || self.inner.tcp_accept(l))
    }
    #[track_caller]
    fn tcp_connect_start(&self, addr: SocketAddr, opts: &[SockOpt]) -> io::Result<Self::TcpStream> {
        let _call = self.on_network();
        self.inner.tcp_connect_start(addr, opts)
    }
    #[track_caller]
    fn tcp_socket(&self, family: IpFamily, opts: &[SockOpt]) -> io::Result<Self::TcpStream> {
        let _call = self.on_network();
        self.inner.tcp_socket(family, opts)
    }
    #[track_caller]
    fn udp_bind(&self, addr: SocketAddr, opts: &[SockOpt]) -> io::Result<Self::UdpSocket> {
        let _call = self.on_network();
        self.inner.udp_bind(addr, opts)
    }
    #[track_caller]
    fn udp_connect(&self, s: &Self::UdpSocket, peer: SocketAddr) -> io::Result<()> {
        let _call = self.on_socket("net.udp_connect", AsDescriptor::<Inner>::as_descriptor(s), || format!(" {peer}"));
        self.inner.udp_connect(s, peer)
    }
    #[track_caller]
    fn send_to(&self, s: &(impl AsSocket<Self> + ?Sized), buf: &[u8], to: SocketAddr) -> io::Result<Option<usize>> {
        let _call = self.on_socket("net.send_to", s.as_descriptor(), || format!(" {to} len={}", buf.len()));
        looked("net.send_to", || self.inner.send_to(&Named(s.as_descriptor()), buf, to))
    }
    #[track_caller]
    fn recv_from(&self, s: &(impl AsSocket<Self> + ?Sized), buf: &mut [u8]) -> io::Result<Option<(usize, NetAddr)>> {
        let _call = self.on_socket("net.recv_from", s.as_descriptor(), || format!(" len={}", buf.len()));
        looked("net.recv_from", || self.inner.recv_from(&Named(s.as_descriptor()), buf))
    }
    #[track_caller]
    fn send_msg(&self, s: &(impl AsSocket<Self> + ?Sized), msg: &SendMsg<'_>) -> io::Result<Option<usize>> {
        let _call = self.on_socket("net.send_msg", s.as_descriptor(), || {
            format!(" {} len={}", msg.meta.to.map_or_else(String::new, |t| format!("{t}")), msg.bytes.len())
        });
        looked("net.send_msg", || self.inner.send_msg(&Named(s.as_descriptor()), msg))
    }
    #[track_caller]
    fn recv_msg(&self, s: &(impl AsSocket<Self> + ?Sized), msg: &mut RecvMsg<'_>) -> io::Result<Option<usize>> {
        let _call = self.on_socket("net.recv_msg", s.as_descriptor(), || format!(" len={}", msg.buf.len()));
        looked("net.recv_msg", || self.inner.recv_msg(&Named(s.as_descriptor()), msg))
    }
    #[track_caller]
    fn send_batch(&self, s: &(impl AsSocket<Self> + ?Sized), msgs: &[SendMsg<'_>]) -> io::Result<Option<usize>> {
        let _call = self.on_socket("net.send_batch", s.as_descriptor(), || format!(" {} messages", msgs.len()));
        looked("net.send_batch", || self.inner.send_batch(&Named(s.as_descriptor()), msgs))
    }
    #[track_caller]
    fn recv_batch(&self, s: &(impl AsSocket<Self> + ?Sized), msgs: &mut [RecvMsg<'_>]) -> io::Result<Option<usize>> {
        let _call = self.on_socket("net.recv_batch", s.as_descriptor(), || format!(" {} messages", msgs.len()));
        looked("net.recv_batch", || self.inner.recv_batch(&Named(s.as_descriptor()), msgs))
    }
    #[track_caller]
    fn socket_of<'a>(&self, fd: &'a (dyn AsDescriptor<Self> + Sync)) -> io::Result<Option<SocketView<'a, Self>>> {
        let _call = announce("net.socket_of", || self.socket_name(fd.as_descriptor()));
        let named = Named(fd.as_descriptor());
        let Some(view) = self.inner.socket_of(&named)? else { return Ok(None) };
        Ok(Some(SocketView::new(fd, view.kind(), view.domain())))
    }
    #[track_caller]
    fn unix_stream_listen(&self, path: &Path, backlog: u32, opts: &[SockOpt]) -> io::Result<Self::UnixStreamListener> {
        let _call = announce("net.unix_stream_listen", || format!("{}", path.display()));
        self.inner.unix_stream_listen(path, backlog, opts)
    }
    #[track_caller]
    fn unix_stream_accept(&self, l: &Self::UnixStreamListener) -> io::Result<Option<(Self::UnixStream, NetAddr)>> {
        let _call = announce("net.unix_stream_accept", String::new);
        looked("net.unix_stream_accept", || self.inner.unix_stream_accept(l))
    }
    #[track_caller]
    fn unix_stream_connect(&self, path: &Path, opts: &[SockOpt]) -> io::Result<Option<Self::UnixStream>> {
        let _call = announce("net.unix_stream_connect", || format!("{}", path.display()));
        looked("net.unix_stream_connect", || self.inner.unix_stream_connect(path, opts))
    }
    #[track_caller]
    fn unix_stream_connect_by(&self, path: &Path, opts: &[SockOpt], deadline: Timestamp) -> io::Result<Option<Self::UnixStream>> {
        self.retried(deadline, || self.unix_stream_connect(path, opts))
    }
    #[track_caller]
    fn unix_stream_pair(&self) -> io::Result<(Self::UnixStream, Self::UnixStream)> {
        let _call = begin_call();
        self.inner.unix_stream_pair()
    }
    #[track_caller]
    fn unix_seqpacket_connect_by(&self, path: &Path, opts: &[SockOpt], deadline: Timestamp) -> io::Result<Option<Self::UnixSeqpacket>> {
        self.retried(deadline, || self.unix_seqpacket_connect(path, opts))
    }
    #[track_caller]
    fn send(&self, s: &(impl AsSocket<Self> + ?Sized), buf: &[u8]) -> io::Result<Option<usize>> {
        let _call = self.on_socket("net.send", s.as_descriptor(), || format!(" len={}", buf.len()));
        looked("net.send", || self.inner.send(&Named(s.as_descriptor()), buf))
    }
    #[track_caller]
    fn recv(&self, s: &(impl AsSocket<Self> + ?Sized), buf: &mut [u8]) -> io::Result<Option<usize>> {
        let _call = self.on_socket("net.recv", s.as_descriptor(), || format!(" len={}", buf.len()));
        looked("net.recv", || self.inner.recv(&Named(s.as_descriptor()), buf))
    }
    #[track_caller]
    fn recv_errqueue(&self, s: &(impl AsSocket<Self> + ?Sized)) -> io::Result<Option<TxReport>> {
        let _call = self.on_socket("net.recv_errqueue", s.as_descriptor(), String::new);
        looked("net.recv_errqueue", || self.inner.recv_errqueue(&Named(s.as_descriptor())))
    }
    #[track_caller]
    fn received_socket(&self, fd: Self::ReceivedFd) -> Result<Self::ReceivedSocket, HandBackError<Self::ReceivedFd>> {
        let _call = announce("net.received_socket", || self.socket_name(AsDescriptor::<Inner>::as_descriptor(&fd)));
        self.inner.received_socket(fd)
    }
    #[track_caller]
    fn setsockopt(&self, s: &(impl AsSocket<Self> + ?Sized), opt: SockOpt) -> io::Result<()> {
        let _call = self.on_socket("net.setsockopt", s.as_descriptor(), || format!(" {opt:?}"));
        self.inner.setsockopt(&Named(s.as_descriptor()), opt)
    }
    #[track_caller]
    fn sock_info(&self, s: &(impl AsSocket<Self> + ?Sized)) -> io::Result<SockInfo> {
        let _call = self.on_socket("net.sock_info", s.as_descriptor(), String::new);
        self.inner.sock_info(&Named(s.as_descriptor()))
    }
    #[track_caller]
    fn local_addr(&self, s: &(impl AsSocket<Self> + ?Sized)) -> io::Result<NetAddr> {
        let _call = self.on_socket("net.local_addr", s.as_descriptor(), String::new);
        self.inner.local_addr(&Named(s.as_descriptor()))
    }
    #[track_caller]
    fn peer_addr(&self, s: &(impl AsSocket<Self> + ?Sized)) -> io::Result<NetAddr> {
        let _call = self.on_socket("net.peer_addr", s.as_descriptor(), String::new);
        self.inner.peer_addr(&Named(s.as_descriptor()))
    }
    #[track_caller]
    fn take_error(&self, s: &(impl AsSocket<Self> + ?Sized)) -> io::Result<Option<io::Error>> {
        let _call = self.on_socket("net.take_error", s.as_descriptor(), String::new);
        self.inner.take_error(&Named(s.as_descriptor()))
    }
    #[track_caller]
    fn shutdown(&self, s: &(impl AsSocket<Self> + ?Sized), how: Shutdown) -> io::Result<()> {
        let _call = self.on_socket("net.shutdown", s.as_descriptor(), || format!(" {how:?}"));
        self.inner.shutdown(&Named(s.as_descriptor()), how)
    }
    #[track_caller]
    fn poll(&self, s: &(impl AsSocket<Self> + ?Sized), interest: Interest) -> io::Result<Option<Readiness>> {
        let _world = WorldCall::enter();
        let s = s.as_descriptor();
        looked("net.poll", || self.os.poll_socket("poll", s.fd()?, &self.socket_name(s), interest, None))
    }
    #[track_caller]
    fn poll_by(&self, s: &(impl AsSocket<Self> + ?Sized), interest: Interest, deadline: Timestamp) -> io::Result<Option<Readiness>> {
        let _world = WorldCall::enter();
        let s = s.as_descriptor();
        self.os.poll_socket("poll_by", s.fd()?, &self.socket_name(s), interest, Some(deadline))
    }
    #[track_caller]
    fn unix_seqpacket_pair(&self) -> io::Result<(Self::UnixSeqpacket, Self::UnixSeqpacket)> {
        let _call = begin_call();
        self.inner.unix_seqpacket_pair()
    }
    #[track_caller]
    fn unix_seqpacket_listen(&self, path: &Path, backlog: u32, opts: &[SockOpt]) -> io::Result<Self::UnixSeqpacketListener> {
        let _call = announce("net.unix_seqpacket_listen", || format!("{}", path.display()));
        self.inner.unix_seqpacket_listen(path, backlog, opts)
    }
    #[track_caller]
    fn unix_seqpacket_connect(&self, path: &Path, opts: &[SockOpt]) -> io::Result<Option<Self::UnixSeqpacket>> {
        let _call = announce("net.unix_seqpacket_connect", || format!("{}", path.display()));
        self.inner.unix_seqpacket_connect(path, opts)
    }
    #[track_caller]
    fn unix_seqpacket_accept(&self, l: &Self::UnixSeqpacketListener) -> io::Result<Option<(Self::UnixSeqpacket, NetAddr)>> {
        let _call = announce("net.unix_seqpacket_accept", String::new);
        self.inner.unix_seqpacket_accept(l)
    }
    #[track_caller]
    fn unix_seqpacket_accept_by(&self, l: &Self::UnixSeqpacketListener, deadline: Timestamp) -> io::Result<Option<(Self::UnixSeqpacket, NetAddr)>> {
        self.ready(l.as_fd(), Interest::READABLE, deadline)?;
        self.unix_seqpacket_accept(l)
    }
    #[track_caller]
    fn send_fds(&self, s: &Self::UnixSeqpacket, fds: &[&(dyn AsDescriptor<Self> + Sync)], bytes: &[u8]) -> io::Result<Option<usize>> {
        let _call = announce("net.send_fds", || sent(fds, bytes));
        let _world = WorldCall::enter();
        let names: Vec<Named<'_>> = fds.iter().map(|f| Named(f.as_descriptor())).collect();
        let fds: Vec<&(dyn AsDescriptor<Inner> + Sync)> = names.iter().map(|n| n as &(dyn AsDescriptor<Inner> + Sync)).collect();
        self.inner.send_fds(s, &fds, bytes)
    }
    #[track_caller]
    fn send_fds_by(&self, s: &Self::UnixSeqpacket, fds: &[&(dyn AsDescriptor<Self> + Sync)], bytes: &[u8], deadline: Timestamp) -> io::Result<Option<usize>> {
        self.ready(s.as_fd(), Interest::WRITABLE, deadline)?;
        self.send_fds(s, fds, bytes)
    }
    #[track_caller]
    fn recv_fds(&self, s: &Self::UnixSeqpacket, buf: &mut [u8], max_fds: usize) -> io::Result<Option<(usize, Vec<Self::ReceivedFd>)>> {
        let _call = announce("net.recv_fds", String::new);
        self.inner.recv_fds(s, buf, max_fds)
    }
    #[track_caller]
    fn recv_fds_by(&self, s: &Self::UnixSeqpacket, buf: &mut [u8], max_fds: usize, deadline: Timestamp) -> io::Result<Option<(usize, Vec<Self::ReceivedFd>)>> {
        self.ready(s.as_fd(), Interest::READABLE, deadline)?;
        self.recv_fds(s, buf, max_fds)
    }
    #[track_caller]
    fn unix_stream_send_fds(&self, s: &Self::UnixStream, fds: &[&(dyn AsDescriptor<Self> + Sync)], bytes: &[u8]) -> io::Result<Option<usize>> {
        let _call = announce("net.unix_stream_send_fds", || sent(fds, bytes));
        let _world = WorldCall::enter();
        let names: Vec<Named<'_>> = fds.iter().map(|f| Named(f.as_descriptor())).collect();
        let fds: Vec<&(dyn AsDescriptor<Inner> + Sync)> = names.iter().map(|n| n as &(dyn AsDescriptor<Inner> + Sync)).collect();
        looked("net.unix_stream_send_fds", || self.inner.unix_stream_send_fds(s, &fds, bytes))
    }
    #[track_caller]
    fn unix_stream_send_fds_by(&self, s: &Self::UnixStream, fds: &[&(dyn AsDescriptor<Self> + Sync)], bytes: &[u8], deadline: Timestamp) -> io::Result<Option<usize>> {
        self.ready(s.as_fd(), Interest::WRITABLE, deadline)?;
        self.unix_stream_send_fds(s, fds, bytes)
    }
    #[track_caller]
    fn unix_stream_recv_fds(&self, s: &Self::UnixStream, buf: &mut [u8], fds: &mut Vec<Self::ReceivedFd>) -> io::Result<Option<usize>> {
        let _call = announce("net.unix_stream_recv_fds", String::new);
        looked("net.unix_stream_recv_fds", || self.inner.unix_stream_recv_fds(s, buf, fds))
    }
    #[track_caller]
    fn unix_stream_recv_fds_by(&self, s: &Self::UnixStream, buf: &mut [u8], fds: &mut Vec<Self::ReceivedFd>, deadline: Timestamp) -> io::Result<Option<usize>> {
        self.ready(s.as_fd(), Interest::READABLE, deadline)?;
        self.unix_stream_recv_fds(s, buf, fds)
    }
    #[track_caller]
    fn peer_credentials(&self, s: &(impl AsSocket<Self> + ?Sized)) -> io::Result<PeerCredentials> {
        let _call = self.on_socket("net.peer_credentials", s.as_descriptor(), String::new);
        self.inner.peer_credentials(&Named(s.as_descriptor()))
    }
    #[track_caller]
    fn ethtool_drvinfo(&self, ifname: &str) -> io::Result<EthtoolDrvInfo> {
        let _call = begin_call();
        self.inner.ethtool_drvinfo(ifname)
    }
    #[track_caller]
    fn if_nametoindex(&self, ifname: &str) -> io::Result<u32> {
        let _call = begin_call();
        self.inner.if_nametoindex(ifname)
    }
    #[track_caller]
    fn xdp_features(&self, ifindex: u32) -> io::Result<XdpCaps> {
        let _call = self.on_network();
        self.inner.xdp_features(ifindex)
    }
    #[track_caller]
    fn ethtool_rings(&self, ifname: &str) -> io::Result<EthtoolRings> {
        let _call = self.on_network();
        self.inner.ethtool_rings(ifname)
    }
    #[track_caller]
    fn ethtool_features(&self, ifname: &str) -> io::Result<Vec<EthtoolFeature>> {
        let _call = self.on_network();
        self.inner.ethtool_features(ifname)
    }
    #[track_caller]
    fn devlink_ports(&self) -> io::Result<Vec<DevlinkPort>> {
        let _call = self.on_network();
        self.inner.devlink_ports()
    }
    #[track_caller]
    fn devlink_eswitch_mode(&self, handle: &DevlinkHandle) -> io::Result<EswitchMode> {
        let _call = self.on_network();
        self.inner.devlink_eswitch_mode(handle)
    }
    #[track_caller]
    fn devlink_info(&self, handle: &DevlinkHandle) -> io::Result<DevlinkInfo> {
        let _call = self.on_network();
        self.inner.devlink_info(handle)
    }
    #[track_caller]
    fn netdev_queue_get(&self, ifindex: u32, queue: u32, kind: QueueType) -> io::Result<QueueBindings> {
        let _call = self.on_network();
        self.inner.netdev_queue_get(ifindex, queue, kind)
    }
    #[track_caller]
    fn netdev_queues(&self, ifindex: u32) -> io::Result<Vec<NetdevQueue>> {
        let _call = self.on_network();
        self.inner.netdev_queues(ifindex)
    }
    #[track_caller]
    fn xdp_umem(&self, cfg: &XdpUmemConfig) -> io::Result<Self::XdpUmem> {
        let _call = self.on_network();
        self.inner.xdp_umem(cfg)
    }
    #[track_caller]
    fn xdp_umem_over<M: Mapped + 'static>(&self, map: M, offset: usize, cfg: &XdpUmemConfig) -> Result<Self::XdpUmem, HandBackError<M>> {
        let _call = self.on_network();
        self.inner.xdp_umem_over(map, offset, cfg)
    }
    #[expect(unsafe_code, reason = "a contract: the caller upholds `Net::xdp_umem_over_raw`'s `# Safety`")]
    #[track_caller]
    unsafe fn xdp_umem_over_raw(&self, memory: NonNull<u8>, cfg: &XdpUmemConfig) -> io::Result<Self::XdpUmem> {
        let _call = self.on_network();
        // SAFETY: the caller's contract, passed on.
        unsafe { self.inner.xdp_umem_over_raw(memory, cfg) }
    }
    #[track_caller]
    fn xdp_bind(&self, umem: &Self::XdpUmem, bind: &XdpBind) -> io::Result<(Self::XdpRx, Self::XdpTx)> {
        let _call = self.on_network();
        let (rx, tx) = self.inner.xdp_bind(umem, bind)?;
        let kernel = self.os.kernel();
        Ok((SimXdpRx::new(rx, kernel.clone()), SimXdpTx::new(tx, kernel.clone())))
    }
    #[track_caller]
    fn xdp_kick_tx(&self, tx: &Self::XdpTx) -> io::Result<Option<()>> {
        let _call = self.on_network();
        self.inner.xdp_kick_tx(tx.inner())
    }
    #[track_caller]
    fn xdp_kick_rx(&self, rx: &Self::XdpRx) -> io::Result<Option<()>> {
        let _call = self.on_network();
        self.inner.xdp_kick_rx(rx.inner())
    }
    #[track_caller]
    fn xdp_statistics(&self, s: &(impl AsSocket<Self> + ?Sized)) -> io::Result<XdpStatistics> {
        let _call = self.on_network();
        self.inner.xdp_statistics(&Named(s.as_descriptor()))
    }
    #[track_caller]
    fn xdp_options(&self, s: &(impl AsSocket<Self> + ?Sized)) -> io::Result<XdpOptions> {
        let _call = self.on_network();
        self.inner.xdp_options(&Named(s.as_descriptor()))
    }
    #[expect(unsafe_code, reason = "a contract: the caller upholds `Net::devmem_bind_rx`'s `# Safety`")]
    #[track_caller]
    unsafe fn devmem_bind_rx<F: AsDescriptor<Self>, L>(&self, ifindex: u32, queues: &[u32], buf: &DmaBuf<F, L>) -> io::Result<DevmemBinding<Self::ReceivedFd>> {
        let _call = self.on_network();
        let buf = DmaBuf::from_exported(Named(buf.as_descriptor()), buf.size());
        // SAFETY: the caller's contract, passed on: the same dma-buf, named for the inner calls.
        unsafe { self.inner.devmem_bind_rx(ifindex, queues, &buf) }
    }
    #[track_caller]
    fn devmem_bind_tx<F: AsDescriptor<Self>, L>(&self, ifindex: u32, buf: &DmaBuf<F, L>) -> io::Result<DevmemBinding<Self::ReceivedFd>> {
        let _call = self.on_network();
        let buf = DmaBuf::from_exported(Named(buf.as_descriptor()), buf.size());
        self.inner.devmem_bind_tx(ifindex, &buf)
    }
    #[expect(unsafe_code, reason = "a contract: the caller upholds `Net::send_devmem`'s `# Safety`")]
    #[track_caller]
    unsafe fn send_devmem(&self, s: &Self::TcpStream, binding: &DevmemBinding<Self::ReceivedFd>, range: Range<u64>) -> io::Result<Option<usize>> {
        let _call = self.on_socket("net.send_devmem", AsDescriptor::<Inner>::as_descriptor(s), || format!(" binding {} {range:?}", binding.id()));
        // SAFETY: the caller's contract, passed on.
        looked("net.send_devmem", || unsafe { self.inner.send_devmem(s, binding, range.clone()) })
    }
    #[track_caller]
    fn recv_devmem(&self, s: &Self::TcpStream, buf: &mut [u8], fragments: &mut Vec<DevmemFragment>) -> io::Result<Option<usize>> {
        let _call = self.on_socket("net.recv_devmem", AsDescriptor::<Inner>::as_descriptor(s), || format!(" len={}", buf.len()));
        looked("net.recv_devmem", || self.inner.recv_devmem(s, buf, fragments))
    }
    #[expect(unsafe_code, reason = "a contract: the caller upholds `Net::devmem_dontneed`'s `# Safety`")]
    #[track_caller]
    unsafe fn devmem_dontneed(&self, s: &Self::TcpStream, tokens: &[DevmemTokens]) -> io::Result<usize> {
        let _call = self.on_socket("net.devmem_dontneed", AsDescriptor::<Inner>::as_descriptor(s), || format!(" {} runs", tokens.len()));
        // SAFETY: the caller's contract, passed on.
        unsafe { self.inner.devmem_dontneed(s, tokens) }
    }
    fn now(&self) -> Timestamp {
        worldports::Clock::now(self.os.clock())
    }
}
