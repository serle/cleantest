//! `SimKernel`'s answers for the simulated network: the interface and queue facts, the `AF_XDP`
//! socket's requests and the devmem bindings, each the network's own after it ran up to now.

use core::ptr::NonNull;
use std::{
    io,
    os::fd::{BorrowedFd, OwnedFd},
    sync::{Arc, MutexGuard},
};

use cleantest_machine::Cap;
use worldports::XdpBind;

use super::{
    SimKernel,
    objects::{DmaBuf, Object},
};
use crate::network::{Registration, State, errno};

/// Expands to `SimKernel`'s `Kernel` rows for the simulated network.
macro_rules! network_rows {
    () => {
        #[track_caller]
        fn if_nametoindex(&self, ifname: &str) -> io::Result<u32> {
            self.network().index_of(ifname)
        }
        #[track_caller]
        fn netdev_queue_get(&self, ifindex: u32, queue: u32, kind: QueueType) -> io::Result<QueueBindings> {
            self.network().queue_bindings(ifindex, queue, kind)
        }
        #[track_caller]
        fn netdev_queues(&self, ifindex: u32) -> io::Result<Vec<NetdevQueue>> {
            self.network().queues(ifindex)
        }
        #[track_caller]
        fn xdp_features(&self, ifindex: u32) -> io::Result<XdpCaps> {
            self.network().xdp_caps(ifindex)
        }
        #[track_caller]
        fn ethtool_rings(&self, ifname: &str) -> io::Result<EthtoolRings> {
            self.network().rings(ifname)
        }
        #[track_caller]
        fn ethtool_features(&self, ifname: &str) -> io::Result<Vec<EthtoolFeature>> {
            let features = self.network().features(ifname)?;
            match features {
                Some(f) => Ok(f),
                None => self.decline(format!("ETHTOOL_MSG_FEATURES_GET of {ifname}"), "a simulated card's offloads are not modelled".into()),
            }
        }
        #[track_caller]
        fn devlink_ports(&self) -> io::Result<Vec<DevlinkPort>> {
            // No simulated card registers a devlink instance.
            Ok(Vec::new())
        }
        #[track_caller]
        fn devlink_eswitch_mode(&self, _handle: &DevlinkHandle) -> io::Result<EswitchMode> {
            Err(io::Error::from_raw_os_error(libc::ENODEV))
        }
        #[track_caller]
        fn devlink_info(&self, _handle: &DevlinkHandle) -> io::Result<DevlinkInfo> {
            Err(io::Error::from_raw_os_error(libc::ENODEV))
        }
        #[track_caller]
        fn xdp_socket(&self) -> io::Result<OwnedFd> {
            self.xsk_made()
        }
        #[track_caller]
        unsafe fn xdp_umem_reg(&self, fd: BorrowedFd<'_>, addr: NonNull<u8>, len: usize, chunk_size: u32, headroom: u32) -> io::Result<()> {
            // SAFETY: the caller's contract (`Kernel::xdp_umem_reg`'s `# Safety`), passed on.
            unsafe { self.xsk_registered(fd, addr, len, chunk_size, headroom) }
        }
        #[track_caller]
        fn xdp_ring_size(&self, fd: BorrowedFd<'_>, ring: XdpRing, entries: u32) -> io::Result<()> {
            let socket = self.xsk(fd)?;
            self.network().xsk_ring(socket, ring, entries)
        }
        #[track_caller]
        fn xdp_bind(&self, fd: BorrowedFd<'_>, bind: &XdpBind, shared: Option<BorrowedFd<'_>>) -> io::Result<()> {
            self.xsk_bound(fd, bind, shared)
        }
        #[track_caller]
        unsafe fn devmem_bind_rx(&self, ifindex: u32, queues: &[u32], dmabuf: BorrowedFd<'_>) -> io::Result<(u32, OwnedFd)> {
            self.devmem_bound_rx(ifindex, queues, dmabuf)
        }
        #[track_caller]
        fn devmem_bind_tx(&self, ifindex: u32, dmabuf: BorrowedFd<'_>) -> io::Result<(u32, OwnedFd)> {
            self.devmem_bound_tx(ifindex, dmabuf)
        }
    };
}

pub(super) use network_rows;

impl SimKernel {
    /// The network, run up to the world's now.
    pub(crate) fn network(&self) -> MutexGuard<'_, State> {
        // Read before the lock: a scheduled run's clock takes the scheduler's.
        let now = self.process().machine.clock.now_unobserved();
        self.process().machine.network.at(now)
    }

    /// Journals what happened on the wire since the last call.
    pub(crate) fn tell_network(&self) {
        self.process().machine.network.tell(self.process());
    }

    /// The simulated `AF_XDP` socket `fd` is, if it is one.
    pub(crate) fn xsk_of(&self, fd: BorrowedFd<'_>) -> Option<u32> {
        match self.objects().find(fd) {
            Some(Object::Xsk(socket)) => Some(socket),
            _ => None,
        }
    }

    /// The same; `ENOTSOCK` for any other descriptor.
    pub(super) fn xsk(&self, fd: BorrowedFd<'_>) -> io::Result<u32> {
        self.xsk_of(fd).ok_or_else(|| errno(libc::ENOTSOCK))
    }

    /// `socket(AF_XDP)`: `EPERM` without `CAP_NET_RAW`.
    pub(super) fn xsk_made(&self) -> io::Result<OwnedFd> {
        if !self.host().machine.caps().has(Cap::NET_RAW) {
            return Err(errno(libc::EPERM));
        }
        let socket = self.network().xsk_new()?;
        self.new_object(c"cleantest-xsk", Object::Xsk(socket), "AF_XDP socket")
    }

    /// `XDP_UMEM_REG`: `ENOBUFS` when the pages cannot be pinned.
    ///
    /// # Safety
    ///
    /// As `Kernel::xdp_umem_reg`.
    pub(super) unsafe fn xsk_registered(&self, fd: BorrowedFd<'_>, addr: NonNull<u8>, len: usize, chunk_size: u32, headroom: u32) -> io::Result<()> {
        let socket = self.xsk(fd)?;
        let at = addr.addr().get();
        let recorded = self.process().maps.run_at(at).is_some_and(|r| at + len <= r.addr + r.len);
        let pinned = self.process().pin_bytes(len as u64).map_err(|_| errno(libc::ENOBUFS))?;
        let registration = Registration {
            addr,
            len,
            chunk_size,
            headroom,
            recorded,
            pinned,
        };
        // SAFETY: the caller's contract; `recorded` is read from the world's record of mappings,
        // whose every unmap tells the network first (`unmap`, `release_run`, `map`).
        unsafe { self.network().xsk_register(socket, registration) }
    }

    /// `bind(2)` of the socket.
    pub(super) fn xsk_bound(&self, fd: BorrowedFd<'_>, bind: &XdpBind, shared: Option<BorrowedFd<'_>>) -> io::Result<()> {
        let socket = self.xsk(fd)?;
        let shared = shared.map(|fd| self.xsk(fd)).transpose()?;
        self.network().xsk_bind(socket, bind, shared)
    }

    /// The file behind the ring of `fd` mapped at `offset`, or `None` when `fd` is no simulated
    /// `AF_XDP` socket.
    pub(super) fn xsk_backing(&self, fd: BorrowedFd<'_>, offset: u64) -> Option<io::Result<OwnedFd>> {
        let socket = self.xsk_of(fd)?;
        Some(self.network().xsk_ring_file(socket, offset))
    }

    /// The dma-buf `fd` is, if it is one.
    pub(crate) fn dma_buf_at(&self, fd: BorrowedFd<'_>) -> Option<Arc<DmaBuf>> {
        match self.objects().find(fd) {
            Some(Object::DmaBuf(b)) => Some(b),
            _ => None,
        }
    }

    /// `NETDEV_CMD_BIND_RX`: `EPERM` without `CAP_NET_ADMIN`, before anything is looked at.
    pub(super) fn devmem_bound_rx(&self, ifindex: u32, queues: &[u32], dmabuf: BorrowedFd<'_>) -> io::Result<(u32, OwnedFd)> {
        if !self.host().machine.caps().has(Cap::NET_ADMIN) {
            return Err(errno(libc::EPERM));
        }
        let buf = self.dma_buf_at(dmabuf);
        let id = self.network().devmem_bind_rx(ifindex, queues, buf)?;
        self.devmem_socket(id)
    }

    /// `NETDEV_CMD_BIND_TX`, which asks no capability.
    pub(super) fn devmem_bound_tx(&self, ifindex: u32, dmabuf: BorrowedFd<'_>) -> io::Result<(u32, OwnedFd)> {
        let buf = self.dma_buf_at(dmabuf);
        let id = self.network().devmem_bind_tx(ifindex, buf)?;
        self.devmem_socket(id)
    }

    /// The netlink socket that holds binding `id`.
    fn devmem_socket(&self, id: u32) -> io::Result<(u32, OwnedFd)> {
        match self.new_object(c"cleantest-netlink", Object::DevmemBinding(id), "netlink socket") {
            Ok(fd) => Ok((id, fd)),
            Err(e) => {
                self.network().devmem_unbound(id);
                Err(e)
            }
        }
    }

    /// The last descriptor of a modelled object is closed: what the network holds for it ends.
    pub(super) fn object_ended(&self, object: &Object) {
        match object {
            Object::Xsk(socket) => {
                let now = self.process().machine.clock.now_unobserved();
                self.network().xsk_closed(*socket, now);
            }
            Object::DevmemBinding(id) => self.network().devmem_unbound(*id),
            Object::HugeFile(key) => {
                let mut h = self.host();
                h.huge_files.remove(key);
                let _ = h.machine.pools_mut().unname(*key);
                h.huge_release(*key);
                return;
            }
            Object::Udp(id) => self.network().udp_closed(*id),
            Object::Tcp(id) => self.network().tcp_closed(*id),
            _ => return,
        }
        self.tell_network();
    }

    /// What a wait on `fd` would be on, for a descriptor whose readiness nothing in the world
    /// moves on its own: an `AF_XDP` socket's.
    pub(crate) fn never_ready(&self, fd: BorrowedFd<'_>) -> Option<&'static str> {
        match self.objects().find(fd) {
            Some(Object::Xsk(_)) => Some("AF_XDP"),
            _ => None,
        }
    }
}
