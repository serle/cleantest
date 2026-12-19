//! A small DPDK program: both ports of the world's cable, each with one queue each way, driven
//! through the library's own functions.

use core::{
    ffi::CStr,
    iter, ptr, slice,
    sync::atomic::{AtomicU8, Ordering},
    time::Duration,
};

use std::ffi::CString;

use cleantest_contract::SimWorld;
use devlib_dpdk::{Bound, Eal, Mempool, MempoolSpec, abi, per_lcore__lcore_id};
use worldports::prelude::*;

/// The entries the program calls.
#[devlib::table(library = devlib_dpdk::Dpdk)]
pub struct Dpdk {
    pub rte_eth_fp_ops: _,
    pub rte_mempool_ops_table: _,
    pub rte_eal_init: _,
    pub rte_eal_cleanup: _,
    pub rte_eal_iova_mode: _,
    pub rte_lcore_count: _,
    pub rte_eal_remote_launch: _,
    pub rte_pktmbuf_pool_create: _,
    pub rte_mempool_free: _,
    pub rte_mempool_in_use_count: _,
    pub rte_pktmbuf_free_bulk: _,
    pub rte_eth_dev_get_port_by_name: _,
    pub rte_eth_dev_configure: _,
    pub rte_eth_rx_queue_setup: _,
    pub rte_eth_tx_queue_setup: _,
    pub rte_eth_dev_start: _,
    pub rte_eth_dev_stop: _,
    pub rte_eth_dev_close: _,
    pub rte_eth_link_get_nowait: _,
    pub rte_eth_stats_get: _,
    pub rte_flow_destroy: _,
    pub rte_eth_call_rx_callbacks: _,
    pub rte_eth_call_tx_callbacks: _,
}

/// Longer than a frame's way over the cable, and shorter than any wait for a link.
pub const SOON: Duration = Duration::from_millis(1);
/// How many packets each pool has.
const PACKETS: usize = 1023;
/// How many descriptors each queue has.
const DESCRIPTORS: u16 = 256;
/// Where a frame's number is: after the two addresses and the type.
pub const NUMBER: usize = 14;

/// A packet of one of the program's pools, which live as long as it: given back or not, its
/// header stays readable.
#[derive(Clone, Copy)]
pub struct Packet(*mut abi::rte_mbuf);

impl Packet {
    /// Puts `bytes` in the packet in place of as many that it has.
    pub fn write(self, bytes: &[u8]) {
        // SAFETY: the header is readable, and the test's threads do not run beside this one.
        let m = unsafe { &mut *self.0 };
        // SAFETY: the bytes are inside the pool's buffer, and nothing reads them meanwhile: a
        // simulated card works between the program's waits.
        unsafe { m.data_mut() }.copy_from_slice(bytes);
    }
    /// Says that the packet, buffers chained to it counted, is `len` bytes long.
    pub fn say_length(self, len: u32) {
        // SAFETY: as in [`write`](Self::write).
        unsafe { (*self.0).pkt_len = len };
    }
    /// The first `len` bytes of its buffer behind the headroom, as they are now.
    pub fn seen(self, len: usize) -> Vec<u8> {
        // SAFETY: as in [`write`](Self::write).
        let m = unsafe { self.0.read() };
        let at = m.buf_addr.cast::<AtomicU8>().wrapping_add(m.data_off.into());
        // SAFETY: the buffer is longer than any frame, and is read as atomics, as a card may be
        // writing it.
        let bytes = unsafe { slice::from_raw_parts(at, len) };
        bytes.iter().map(|b| b.load(Ordering::Relaxed)).collect()
    }
}

/// One end of the cable: a started port and the pool it receives into.
pub struct End {
    dpdk: Bound<SimWorld, &'static Dpdk>,
    pub port: u16,
    pub pool: Mempool<SimWorld>,
    /// Every packet of the pool.
    pub packets: [Packet; PACKETS],
}

/// Both ends, started, with nothing on the cable.
pub struct Program {
    pub dpdk: Bound<SimWorld, &'static Dpdk>,
    pub a: End,
    pub b: End,
    _eal: Eal<SimWorld>,
}

impl Program {
    /// Starts DPDK on the two cards, with one worker beside the calling thread.
    pub fn new(w: &SimWorld) -> Self {
        let dpdk = Dpdk::resolve(w).expect("the library binds");
        let args = ["--in-memory", "--no-telemetry", "--lcores", "0,1", "-a", "0000:01:00.0", "-a", "0000:01:00.1"];
        // SAFETY: the library is simulated: it reads no standard input.
        let eal = unsafe { Eal::init(&dpdk, &args) }.expect("the environment starts");
        let a = End::start(&dpdk, &eal, c"0000:01:00.0", c"a");
        let b = End::start(&dpdk, &eal, c"0000:01:00.1", c"b");
        Self { dpdk, a, b, _eal: eal }
    }
}

/// One port, started.
pub struct Alone {
    pub end: End,
    _eal: Eal<SimWorld>,
}

impl Alone {
    /// Starts DPDK on the card at `pci`.
    pub fn new(w: &SimWorld, pci: &str) -> Self {
        let dpdk = Dpdk::resolve(w).expect("the library binds");
        let args = ["--in-memory", "--no-telemetry", "--lcores", "0", "-a", pci];
        // SAFETY: the library is simulated: it reads no standard input.
        let eal = unsafe { Eal::init(&dpdk, &args) }.expect("the environment starts");
        let name = CString::new(pci).expect("an address");
        Self {
            end: End::start(&dpdk, &eal, &name, c"alone"),
            _eal: eal,
        }
    }
}

/// Frame `number`, to everybody, every byte behind its number the number's lowest.
pub fn frame(number: u32, len: usize) -> Vec<u8> {
    let mut frame = vec![number.to_le_bytes()[0]; len];
    frame[..6].fill(0xff);
    frame[6..12].copy_from_slice(&[2, 0, 0, 0, 0, 1]);
    frame[12..NUMBER].copy_from_slice(&0x88b5_u16.to_be_bytes());
    frame[NUMBER..NUMBER + 4].copy_from_slice(&number.to_be_bytes());
    frame
}

impl End {
    fn start(dpdk: &Bound<SimWorld, &'static Dpdk>, eal: &Eal<SimWorld>, name: &CStr, pool: &CStr) -> Self {
        let spec = MempoolSpec {
            name: pool,
            packets: 1023,
            cache: 0,
            private: 0,
            room: 2176,
            node: None,
        };
        let pool = Mempool::new(dpdk, eal, spec).expect("a pool");
        let mut packets = [ptr::null_mut(); PACKETS];
        let lcore = per_lcore__lcore_id::resolve(dpdk.world()).expect("the lcore's number");
        // SAFETY: the pool is live, and the number is the calling thread's.
        assert_eq!(unsafe { dpdk.alloc_bulk(&lcore, pool.as_ptr(), &mut packets) }, 0);
        // SAFETY: the pool just handed them over, and nothing else has them.
        unsafe { dpdk.rte_pktmbuf_free_bulk(packets.as_mut_ptr(), 1023) };
        let (mut port, conf) = (0, abi::rte_eth_conf::default());
        // SAFETY: a C string, and a place for the number.
        assert_eq!(unsafe { dpdk.rte_eth_dev_get_port_by_name(name.as_ptr(), &raw mut port) }, 0);
        // SAFETY: the port is this program's, and `conf` outlives the call.
        assert_eq!(unsafe { dpdk.rte_eth_dev_configure(port, 1, 1, &raw const conf) }, 0);
        // SAFETY: the port is configured, and the pool is kept with it.
        assert_eq!(unsafe { dpdk.rte_eth_rx_queue_setup(port, 0, DESCRIPTORS, 0, ptr::null(), pool.as_ptr()) }, 0);
        // SAFETY: the port is configured.
        assert_eq!(unsafe { dpdk.rte_eth_tx_queue_setup(port, 0, DESCRIPTORS, 0, ptr::null()) }, 0);
        // SAFETY: the queues are set up.
        assert_eq!(unsafe { dpdk.rte_eth_dev_start(port) }, 0);
        Self {
            dpdk: dpdk.clone(),
            port,
            pool,
            packets: packets.map(Packet),
        }
    }

    /// A packet that holds `bytes`.
    pub fn packet(&self, bytes: &[u8]) -> Packet {
        let lcore = per_lcore__lcore_id::resolve(self.dpdk.world()).expect("the lcore's number");
        let mut packets = [ptr::null_mut(); 1];
        // SAFETY: the pool is live, and the number is the calling thread's.
        assert_eq!(unsafe { self.dpdk.alloc_bulk(&lcore, self.pool.as_ptr(), &mut packets) }, 0);
        // SAFETY: the pool just handed the packet over.
        let m = unsafe { &mut *packets[0] };
        m.data_len = u16::try_from(bytes.len()).expect("a frame's length");
        m.pkt_len = m.data_len.into();
        let packet = Packet(packets[0]);
        packet.write(bytes);
        packet
    }
    /// Hands one packet to the port, and answers how many it took.
    pub fn hand_over(&self, packet: Packet) -> u16 {
        // SAFETY: the port is started; whose the packet is, the simulated library looks at.
        unsafe { self.dpdk.tx_burst(self.port, 0, &mut [packet.0]) }
    }
    /// Sends frames `numbers`, each of `len` bytes.
    pub fn sends(&self, numbers: impl IntoIterator<Item = u32>, len: usize) {
        for number in numbers {
            assert_eq!(self.hand_over(self.packet(&frame(number, len))), 1);
        }
    }
    /// The next frame, if one is there now.
    pub fn poll(&self) -> Option<Vec<u8>> {
        let mut packets = [ptr::null_mut(); 1];
        // SAFETY: the port is started, and the program alone uses its queue.
        if unsafe { self.dpdk.rx_burst(self.port, 0, &mut packets) } == 0 {
            return None;
        }
        // SAFETY: the port handed the packet over: it is the program's alone.
        let packet = unsafe { &*packets[0] };
        // SAFETY: the frame is whole, in this one buffer.
        let frame = unsafe { packet.data() }.to_vec();
        self.free(Packet(packets[0]));
        Some(frame)
    }
    /// The next frame, if one comes within `time`.
    pub fn next(&self, time: Duration) -> Option<Vec<u8>> {
        let clock = self.dpdk.world().clock();
        let until = clock.now() + time;
        loop {
            let came = self.poll();
            if came.is_some() || clock.now() >= until {
                return came;
            }
            clock.sleep_by(clock.now() + Duration::from_micros(5));
        }
    }
    /// The numbers of the frames that come, until none does for `SOON`.
    pub fn numbers(&self) -> Vec<u32> {
        let all = iter::from_fn(|| self.next(SOON));
        all.map(|f| u32::from_be_bytes(f[NUMBER..NUMBER + 4].try_into().expect("four bytes"))).collect()
    }
    /// Gives a packet back.
    pub fn free(&self, packet: Packet) {
        // SAFETY: whose the packet is, the simulated library looks at.
        unsafe { self.dpdk.rte_pktmbuf_free_bulk([packet.0].as_mut_ptr(), 1) };
    }
    pub fn stats(&self) -> abi::rte_eth_stats {
        let mut stats = abi::rte_eth_stats::default();
        // SAFETY: the port exists, and `stats` is valid for the write.
        assert_eq!(unsafe { self.dpdk.rte_eth_stats_get(self.port, &raw mut stats) }, 0);
        stats
    }
    pub fn is_up(&self) -> bool {
        let mut link = abi::rte_eth_link { val64: 0 };
        // SAFETY: the port exists, and `link` is valid for the write.
        assert_eq!(unsafe { self.dpdk.rte_eth_link_get_nowait(self.port, &raw mut link) }, 0);
        link.link_status()
    }
    /// Stops the port, gives its receive queue `pool` instead, and starts it.
    ///
    /// # Safety
    ///
    /// `pool` is live, and stays so while the port receives into it.
    pub unsafe fn receive_into(&self, pool: *mut abi::rte_mempool) {
        // SAFETY: no burst runs on the port.
        assert_eq!(unsafe { self.dpdk.rte_eth_dev_stop(self.port) }, 0);
        // SAFETY: the port is stopped; the pool is live by the contract.
        assert_eq!(unsafe { self.dpdk.rte_eth_rx_queue_setup(self.port, 0, DESCRIPTORS, 0, ptr::null(), pool) }, 0);
        // SAFETY: the queues are set up.
        assert_eq!(unsafe { self.dpdk.rte_eth_dev_start(self.port) }, 0);
    }
}

impl Drop for End {
    /// Stops the port, which gives every packet back before the pool goes.
    fn drop(&mut self) {
        // SAFETY: no burst runs on the port.
        let _ = unsafe { self.dpdk.rte_eth_dev_stop(self.port) };
        // SAFETY: as above, and nothing uses the port after.
        let _ = unsafe { self.dpdk.rte_eth_dev_close(self.port) };
    }
}
