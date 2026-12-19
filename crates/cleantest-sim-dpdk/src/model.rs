//! How each driver's port behaves ([`Model`]): what was measured on a real card of each, which
//! the simulated card does and the conformance cases compare with.

use core::{
    ffi::{CStr, c_int},
    fmt, ptr,
    time::Duration,
};

use cleantest_sim::device::Window;
use devlib_dpdk::abi::{rte_eth_desc_lim, rte_eth_dev_info, rte_eth_dev_portconf, rte_eth_err_handle_mode, rte_eth_rxconf, rte_eth_rxseg_capa, rte_eth_thresh, rte_eth_txconf};

/// A packet may be received in several buffers (`RTE_ETH_RX_OFFLOAD_SCATTER`).
pub(crate) const SCATTER: u64 = 1 << 13;
/// A packet to send may be in several buffers (`RTE_ETH_TX_OFFLOAD_MULTI_SEGS`).
pub(crate) const SEVERAL_BUFFERS: u64 = 1 << 15;
/// A packet may be split over pools (`RTE_ETH_RX_OFFLOAD_BUFFER_SPLIT`).
pub(crate) const BUFFER_SPLIT: u64 = 1 << 20;

/// An Ethernet header, without the checksum behind the frame.
pub(crate) const ETHER_HEADER: usize = 14;
/// The shortest frame on a wire, without its checksum: a shorter one is padded with zeros.
pub(crate) const SHORTEST: usize = 60;
/// The MTU a port has until it is set.
pub(crate) const USUAL_MTU: u16 = 1500;

/// When a driver takes new buffers for the descriptors it has used.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Refill {
    /// A burst that finds this many used ones refills.
    pub(crate) from: usize,
    /// How many at once; all of them but `spare`, and none past the ring's end, where it is
    /// `None`.
    batch: Option<usize>,
    spare: usize,
    /// A burst that took something, and less than it was asked for, looks again.
    again: bool,
}

/// Where a receive queue's driver is with its buffers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Refilled {
    /// How many descriptors wait for a buffer.
    pub(crate) used: usize,
    /// The next descriptor to get one, by its place in the ring.
    place: usize,
}

impl Refill {
    /// How many buffers the driver asks for, on a ring of `ring` descriptors.
    pub(crate) fn wants(&self, at: Refilled, ring: usize) -> usize {
        if at.used < self.from {
            return 0;
        }
        self.batch.unwrap_or_else(|| (at.used - self.spare).min(ring - at.place))
    }
    /// Whether a burst that took `got` of the `asked` looks at its descriptors once more.
    pub(crate) const fn looks_again(&self, got: usize, asked: usize) -> bool {
        self.again && got > 0 && got < asked
    }
}

impl Refilled {
    /// `n` descriptors got their buffers.
    pub(crate) const fn add(&mut self, n: usize, ring: usize) {
        self.used = self.used.saturating_sub(n);
        self.place = (self.place + n) % ring;
    }
}

/// When a driver frees the packets it has sent. None is ever freed by time alone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reclaim {
    /// A burst that leaves this many packets since the last completion asked for asks for one,
    /// and a later burst frees all that it covers.
    ByCompletion(usize),
    /// A burst works in chunks of this many, and frees as many before a chunk that finds fewer
    /// descriptors than that free.
    WhenShort(usize),
}

/// How a port that starts gets its link. At one start it receives nothing for `deaf`. At another
/// it works for `up`, then the link is down for `down`, and then it is deaf as at the first.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Waking {
    pub(crate) deaf: Window,
    pub(crate) up: Window,
    pub(crate) down: Window,
}

/// One driver's port.
pub(crate) struct Model {
    pub(crate) driver: &'static CStr,
    /// The first three bytes of the maker's addresses.
    pub(crate) maker: [u8; 3],
    /// The kernel keeps its interface beside DPDK's port.
    pub(crate) keeps_interface: bool,
    pub(crate) mtu: (u16, u16),
    pub(crate) smallest_buffer: u32,
    pub(crate) longest_packet: u32,
    longest_merged: u32,
    pub(crate) queues: u16,
    addresses: u32,
    split: rte_eth_rxseg_capa,
    pub(crate) rx_offloads: u64,
    pub(crate) rx_queue_offloads: u64,
    pub(crate) tx_offloads: u64,
    pub(crate) tx_queue_offloads: u64,
    pub(crate) hash_table: u16,
    /// The table is as long as there are queues, once there are, where their number is a power
    /// of two.
    table_by_queues: bool,
    hash_key: u8,
    hashed: u64,
    speeds: u32,
    capabilities: u64,
    flags: &'static u32,
    descriptors: rte_eth_desc_lim,
    tx_segments: (u16, u16),
    rx_conf: (u16, rte_eth_thresh),
    tx_conf: (u16, u16, rte_eth_thresh),
    usual: rte_eth_dev_portconf,
    /// A packet may be split at a length; where not, a queue that asks starts with `EIO`.
    pub(crate) splits_at_length: bool,
    /// `rte_eth_dev_set_mtu` on a started port.
    pub(crate) mtu_while_started: bool,
    /// `rte_eth_dev_set_mc_addr_list`.
    pub(crate) multicast_list: bool,
    /// A receive queue of a started port stops on its own.
    pub(crate) stops_queue: bool,
    /// What a start answers where a pool has fewer packets than the queue has descriptors.
    pub(crate) small_pool: c_int,
    /// Such a start keeps the packets it took until the queue is set up again.
    pub(crate) strands: bool,
    /// What a start answers where a queue the port was configured with was not set up.
    pub(crate) no_queues: c_int,
    /// The clock's calls but the enabling one.
    pub(crate) device_time: bool,
    /// `rte_eth_dev_rss_reta_query` with no hashing configured.
    pub(crate) reads_hash_table: bool,
    /// Frames that found no descriptor are in `imissed`, and their bytes in `ibytes`; a frame
    /// received is counted as it arrives, not as it is taken.
    pub(crate) counts_missed: bool,
    /// The card counts what it sends: a frame too long as an error and not as sent, and a short
    /// one with its padding. Where not, the driver counts what it is handed.
    pub(crate) checks_length: bool,
    /// Descriptors that hold a buffer and receive nothing.
    pub(crate) idle_descriptors: usize,
    pub(crate) refill: Refill,
    pub(crate) reclaim: Reclaim,
    /// A frame longer than a buffer takes several descriptors, each buffer with its headroom,
    /// and no queue need ask for it. Where not, a descriptor is made of as many buffers as the
    /// longest frame takes, the first alone with headroom, and a queue that may not scatter is
    /// refused with `ENOMEM`.
    pub(crate) chains: bool,
    /// How many mappings the process may hold: no limit for a card that maps for itself, and has
    /// as many mappings of a range as it was asked for.
    pub(crate) mappings: usize,
    /// What the link does as the port starts; `None` where the kernel keeps it up throughout.
    pub(crate) waking: Option<Waking>,
}

impl fmt::Debug for Model {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Model").field("driver", &self.driver).finish_non_exhaustive()
    }
}

const NO_THRESHOLD: rte_eth_thresh = rte_eth_thresh { pthresh: 0, hthresh: 0, wthresh: 0 };

/// `mlx5_pci`, on a ConnectX-6 Lx.
static MLX5: Model = Model {
    driver: c"mlx5_pci",
    maker: [0x58, 0xa2, 0xe1],
    keeps_interface: true,
    mtu: (68, 9978),
    smallest_buffer: 32,
    longest_packet: 10_000,
    longest_merged: 65_280,
    queues: 1024,
    addresses: 128,
    split: rte_eth_rxseg_capa {
        // A pool for each segment, and an offset.
        bits: 0b11,
        max_nseg: 32,
        reserved: 0,
    },
    rx_offloads: 0x18_621f,
    rx_queue_offloads: 0x18_601f,
    tx_offloads: 0xd_96af,
    tx_queue_offloads: 0,
    hash_table: 512,
    table_by_queues: true,
    hash_key: 40,
    hashed: 0xf000_0000_0803_afbc,
    speeds: 0x520,
    capabilities: 0x14,
    flags: &0x4b,
    descriptors: rte_eth_desc_lim {
        nb_max: 32_768,
        nb_min: 0,
        nb_align: 1,
        nb_seg_max: u16::MAX,
        nb_mtu_seg_max: u16::MAX,
    },
    tx_segments: (40, 40),
    rx_conf: (0, NO_THRESHOLD),
    tx_conf: (0, 0, NO_THRESHOLD),
    usual: rte_eth_dev_portconf {
        burst_size: 64,
        ring_size: 256,
        nb_queues: 8,
    },
    splits_at_length: true,
    mtu_while_started: true,
    multicast_list: true,
    stops_queue: false,
    small_pool: -libc::ENOMEM,
    strands: false,
    no_queues: -libc::EINVAL,
    device_time: false,
    reads_hash_table: false,
    counts_missed: false,
    checks_length: false,
    idle_descriptors: 0,
    refill: Refill {
        from: 64,
        batch: None,
        spare: 4,
        again: true,
    },
    reclaim: Reclaim::ByCompletion(32),
    chains: false,
    mappings: usize::MAX,
    waking: None,
};

/// `net_ice`, on an E810.
static ICE: Model = Model {
    driver: c"net_ice",
    maker: [0xb4, 0x83, 0x51],
    keeps_interface: false,
    mtu: (68, 9702),
    smallest_buffer: 1024,
    longest_packet: 9728,
    longest_merged: 0,
    queues: 256,
    addresses: 64,
    split: rte_eth_rxseg_capa { bits: 0b1, max_nseg: 2, reserved: 0 },
    rx_offloads: 0x19_666f,
    rx_queue_offloads: BUFFER_SPLIT,
    tx_offloads: 0x11_9fbf,
    tx_queue_offloads: 0x1_0000,
    hash_table: 512,
    table_by_queues: false,
    hash_key: 52,
    hashed: 0x7ffc,
    speeds: 0x7f4,
    capabilities: 0,
    flags: &0x2,
    descriptors: rte_eth_desc_lim {
        nb_max: 8160,
        nb_min: 64,
        nb_align: 32,
        nb_seg_max: 0,
        nb_mtu_seg_max: 0,
    },
    tx_segments: (8160, 8),
    rx_conf: (32, rte_eth_thresh { pthresh: 8, hthresh: 8, wthresh: 0 }),
    tx_conf: (32, 32, rte_eth_thresh { pthresh: 32, hthresh: 0, wthresh: 0 }),
    usual: rte_eth_dev_portconf {
        burst_size: 32,
        ring_size: 1024,
        nb_queues: 1,
    },
    splits_at_length: false,
    mtu_while_started: false,
    multicast_list: false,
    stops_queue: true,
    small_pool: -libc::EIO,
    strands: true,
    no_queues: -libc::EIO,
    device_time: true,
    reads_hash_table: true,
    counts_missed: true,
    checks_length: true,
    idle_descriptors: 8,
    refill: Refill {
        from: 65,
        batch: Some(64),
        spare: 0,
        again: false,
    },
    reclaim: Reclaim::WhenShort(32),
    chains: true,
    mappings: 256,
    waking: Some(Waking {
        deaf: Window::new(Duration::from_millis(10), Duration::from_millis(120)),
        up: Window::new(Duration::ZERO, Duration::from_millis(115)),
        down: Window::new(Duration::from_millis(1650), Duration::from_millis(1950)),
    }),
};

impl Model {
    /// The drivers a card may be declared with.
    pub(crate) const DRIVERS: [&'static str; 2] = ["mlx5_pci", "net_ice"];

    /// The model of `driver`; `None` for one no card of which was run.
    pub(crate) fn of(driver: &[u8]) -> Option<&'static Self> {
        [&MLX5, &ICE].into_iter().find(|m| m.driver.to_bytes() == driver)
    }

    /// What the driver answers of a port with `queues` receive queues. The device and the
    /// switch's name are the port's own.
    pub(crate) fn info_with(&self, queues: u16) -> rte_eth_dev_info {
        let mut info = self.info();
        if self.table_by_queues && queues.is_power_of_two() {
            info.reta_size = queues;
        }
        info
    }

    /// What the driver answers of a port nobody configured.
    pub(crate) fn info(&self) -> rte_eth_dev_info {
        let (rx_free, rx_thresh) = self.rx_conf;
        let (tx_rs, tx_free, tx_thresh) = self.tx_conf;
        let (segments, per_frame) = self.tx_segments;
        rte_eth_dev_info {
            driver_name: self.driver.as_ptr(),
            min_mtu: self.mtu.0,
            max_mtu: self.mtu.1,
            dev_flags: ptr::from_ref(self.flags),
            min_rx_bufsize: self.smallest_buffer,
            max_rx_bufsize: u32::MAX,
            max_rx_pktlen: self.longest_packet,
            max_lro_pkt_size: self.longest_merged,
            max_rx_queues: self.queues,
            max_tx_queues: self.queues,
            max_mac_addrs: self.addresses,
            rx_seg_capa: self.split,
            rx_offload_capa: self.rx_offloads,
            tx_offload_capa: self.tx_offloads,
            rx_queue_offload_capa: self.rx_queue_offloads,
            tx_queue_offload_capa: self.tx_queue_offloads,
            reta_size: self.hash_table,
            hash_key_size: self.hash_key,
            rss_algo_capa: 1,
            flow_type_rss_offloads: self.hashed,
            default_rxconf: rte_eth_rxconf {
                rx_thresh,
                rx_free_thresh: rx_free,
                ..Default::default()
            },
            default_txconf: rte_eth_txconf {
                tx_thresh,
                tx_rs_thresh: tx_rs,
                tx_free_thresh: tx_free,
                ..Default::default()
            },
            rx_desc_lim: self.descriptors,
            tx_desc_lim: rte_eth_desc_lim {
                nb_seg_max: segments,
                nb_mtu_seg_max: per_frame,
                ..self.descriptors
            },
            speed_capa: self.speeds,
            default_rxportconf: self.usual,
            default_txportconf: self.usual,
            dev_capa: self.capabilities,
            err_handle_mode: rte_eth_err_handle_mode::NONE,
            ..Default::default()
        }
    }

    /// The descriptors a queue asked for with `n` gets: the driver's usual number for 0, and
    /// `None` for a number it does not take.
    pub(crate) fn descriptors(&self, n: u16) -> Option<usize> {
        let n = if n == 0 { self.usual.ring_size } else { n };
        let lim = &self.descriptors;
        ((lim.nb_min..=lim.nb_max).contains(&n) && n.is_multiple_of(lim.nb_align)).then_some(n.into())
    }

    /// How many buffers one frame sent may be made of.
    pub(crate) fn most_segments(&self) -> usize {
        self.tx_segments.1.into()
    }
}
