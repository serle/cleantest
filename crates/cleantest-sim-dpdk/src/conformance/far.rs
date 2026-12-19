//! The far end of the cable: [`Far`], a second port of this process or a [`Wire`].

use core::{ptr, time::Duration};

use cleantest_conformance::Stop;
use devlib_dpdk::{Eal, Mempool, MempoolSpec, abi};
use worldports::prelude::*;

use super::{
    bench::{PATIENCE, code, poll_by, require},
    rig::Wire,
    tables::Library,
};

/// The far end.
pub(crate) enum Far<'r, W: World> {
    /// A port of this process's environment.
    Port(FarPort<W>),
    /// Something else.
    Wire(&'r mut dyn Wire),
}

/// A started port with one queue each way.
pub(crate) struct FarPort<W: World> {
    dpdk: Library<W>,
    port: u16,
    pool: Mempool<W>,
}

impl<W: World> FarPort<W> {
    const DESCRIPTORS: u16 = 1024;

    pub(crate) fn start(dpdk: &Library<W>, eal: &Eal<W>, port: u16) -> Result<Self, Stop> {
        let spec = MempoolSpec {
            name: c"far",
            packets: 8191,
            cache: 0,
            private: 0,
            room: 2176,
            node: None,
        };
        let pool = Mempool::new(dpdk, eal, spec).map_err(|e| Stop::Environment(format!("the far pool: {}", e.error())))?;
        let conf = abi::rte_eth_conf::default();
        // SAFETY: the port is this suite's alone, and `conf` outlives the call.
        code("the far port's configure", unsafe { dpdk.rte_eth_dev_configure(port, 1, 1, &raw const conf) })?;
        // SAFETY: the port is configured; the pool is kept with it.
        let rx = unsafe { dpdk.rte_eth_rx_queue_setup(port, 0, Self::DESCRIPTORS, 0, ptr::null(), pool.as_ptr()) };
        code("the far port's receive queue", rx)?;
        // SAFETY: the port is configured.
        let tx = unsafe { dpdk.rte_eth_tx_queue_setup(port, 0, Self::DESCRIPTORS, 0, ptr::null()) };
        code("the far port's transmit queue", tx)?;
        // SAFETY: its queues are set up.
        code("the far port's start", unsafe { dpdk.rte_eth_dev_start(port) })?;
        Ok(Self { dpdk: dpdk.clone(), port, pool })
    }

    fn send(&self, frame: &[u8]) -> Result<(), Stop> {
        let w = self.dpdk.world();
        let mut packets = [packet(&self.dpdk, self.pool.as_ptr(), frame)?];
        let sent = poll_by(w, PATIENCE, || {
            // SAFETY: the port is started, and the packet is the suite's until the port takes it.
            (unsafe { self.dpdk.tx_burst(self.port, 0, &mut packets) } == 1).then_some(())
        });
        sent.ok_or_else(|| Stop::Environment("the far port takes no packet".into()))
    }

    fn next(&self, within: Duration) -> Option<Vec<u8>> {
        let w = self.dpdk.world();
        let mut packets = [ptr::null_mut(); 1];
        poll_by(w, within, || {
            // SAFETY: the port is started, and the suite alone uses its queue.
            (unsafe { self.dpdk.rx_burst(self.port, 0, &mut packets) } == 1).then_some(())
        })?;
        // SAFETY: the port handed the packet over: it is the suite's alone.
        let packet = unsafe { &*packets[0] };
        // SAFETY: the frame is whole, in this one buffer.
        let frame = unsafe { packet.data() }.to_vec();
        // SAFETY: the packet is the suite's, and not used again.
        unsafe { self.dpdk.rte_pktmbuf_free_bulk(packets.as_mut_ptr(), 1) };
        Some(frame)
    }
}

impl<W: World> Drop for FarPort<W> {
    fn drop(&mut self) {
        // SAFETY: no burst runs on the port, and nothing uses it after.
        let _ = unsafe { self.dpdk.rte_eth_dev_stop(self.port) };
        // SAFETY: as above.
        let _ = unsafe { self.dpdk.rte_eth_dev_close(self.port) };
    }
}

impl<W: World> Far<'_, W> {
    pub(crate) fn send(&mut self, frame: &[u8]) -> Result<(), Stop> {
        match self {
            Self::Port(port) => port.send(frame),
            Self::Wire(wire) => {
                wire.send(frame);
                Ok(())
            }
        }
    }
    pub(crate) fn next(&mut self, within: Duration) -> Option<Vec<u8>> {
        match self {
            Self::Port(port) => port.next(within),
            Self::Wire(wire) => wire.next(within),
        }
    }
}

/// A packet of `pool` with `frame` in its one buffer.
pub(crate) fn packet<W: World>(dpdk: &Library<W>, pool: *mut abi::rte_mempool, frame: &[u8]) -> Result<*mut abi::rte_mbuf, Stop> {
    let lcore = devlib_dpdk::per_lcore__lcore_id::resolve(dpdk.world()).map_err(|e| Stop::Environment(format!("the lcore's number: {e}")))?;
    let mut packets = [ptr::null_mut(); 1];
    // SAFETY: the pool is live, and the number is the calling thread's.
    code("alloc_bulk", unsafe { dpdk.alloc_bulk(&lcore, pool, &mut packets) })?;
    // SAFETY: the pool handed the packet over: it is this function's alone.
    let m = unsafe { &mut *packets[0] };
    require(usize::from(m.tailroom()) >= frame.len(), || format!("no room for {} bytes", frame.len()))?;
    m.data_len = u16::try_from(frame.len()).unwrap_or(u16::MAX);
    m.pkt_len = m.data_len.into();
    // SAFETY: the bytes are inside the buffer, checked above, and the packet has one use.
    unsafe { m.data_mut() }.copy_from_slice(frame);
    Ok(packets[0])
}
