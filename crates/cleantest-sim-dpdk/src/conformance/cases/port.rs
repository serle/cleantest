//! What a port says of itself, and its life: configured, started, stopped, started again.

use core::ptr;

use cleantest_conformance::{Armed, Stop};
use devlib_dpdk::{MempoolSpec, abi};

use crate::conformance::bench::{Bench, QUIET, RING, code, require, same};

/// The driver's numbers, each with its name.
fn numbers(info: &abi::rte_eth_dev_info) -> Vec<(&'static str, u64)> {
    let (rx, tx) = (&info.rx_desc_lim, &info.tx_desc_lim);
    // SAFETY: the driver's own flags, which live while the environment does.
    let flags = unsafe { info.dev_flags.as_ref() }.copied().unwrap_or(0);
    vec![
        ("min_mtu", info.min_mtu.into()),
        ("max_mtu", info.max_mtu.into()),
        ("dev_flags", flags.into()),
        ("min_rx_bufsize", info.min_rx_bufsize.into()),
        ("max_rx_bufsize", info.max_rx_bufsize.into()),
        ("max_rx_pktlen", info.max_rx_pktlen.into()),
        ("max_lro_pkt_size", info.max_lro_pkt_size.into()),
        ("max_rx_queues", info.max_rx_queues.into()),
        ("max_tx_queues", info.max_tx_queues.into()),
        ("max_mac_addrs", info.max_mac_addrs.into()),
        ("rx_offload_capa", info.rx_offload_capa),
        ("tx_offload_capa", info.tx_offload_capa),
        ("rx_queue_offload_capa", info.rx_queue_offload_capa),
        ("tx_queue_offload_capa", info.tx_queue_offload_capa),
        ("reta_size", info.reta_size.into()),
        ("hash_key_size", info.hash_key_size.into()),
        ("flow_type_rss_offloads", info.flow_type_rss_offloads),
        ("speed_capa", info.speed_capa.into()),
        ("dev_capa", info.dev_capa),
        ("split segments", info.rx_seg_capa.max_nseg.into()),
        ("split pools", info.rx_seg_capa.multi_pools().into()),
        ("split offsets", info.rx_seg_capa.offset_allowed().into()),
        ("rx descriptors", rx.nb_max.into()),
        ("rx descriptors, least", rx.nb_min.into()),
        ("rx descriptors, multiple", rx.nb_align.into()),
        ("tx descriptors", tx.nb_max.into()),
        ("tx segments", tx.nb_seg_max.into()),
        ("tx segments of a frame", tx.nb_mtu_seg_max.into()),
        ("rx_free_thresh", info.default_rxconf.rx_free_thresh.into()),
        ("tx_free_thresh", info.default_txconf.tx_free_thresh.into()),
        ("tx_rs_thresh", info.default_txconf.tx_rs_thresh.into()),
        ("usual burst", info.default_rxportconf.burst_size.into()),
        ("usual ring", info.default_rxportconf.ring_size.into()),
        ("usual queues", info.default_rxportconf.nb_queues.into()),
        ("a kernel's interface", (info.if_index != 0).into()),
    ]
}

/// A port with one queue says of itself what was measured of its driver, and a name that is none's is told.
pub(super) fn facts<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    same("the queues' set-up", bench.set_up(&bench.plain()), Ok(()))?;
    let mut expected = numbers(&bench.model.info_with(1));
    if let Some(kept) = expected.last_mut() {
        kept.1 = bench.model.keeps_interface.into();
    }
    let seen = numbers(&bench.info()?);
    let wrong: Vec<String> = seen
        .iter()
        .zip(&expected)
        .filter(|(s, e)| s != e)
        .map(|(s, e)| format!("{} is {:#x}, not {:#x}", s.0, s.1, e.1))
        .collect();
    require(wrong.is_empty(), || wrong.join(", "))?;
    let mut none = 0;
    // SAFETY: a C string, and a place for the number.
    let found = unsafe { bench.dpdk.rte_eth_dev_get_port_by_name(c"0000:ff:1f.7".as_ptr(), &raw mut none) };
    same("a name that is no port's", found, -libc::ENODEV)?;
    let mut info = abi::rte_eth_dev_info::default();
    // SAFETY: the call checks the number, and `info` is valid for the write.
    same("the facts of port 31", unsafe { bench.dpdk.rte_eth_dev_info_get(31, &raw mut info) }, -libc::ENODEV)
}

/// A port nobody configured is not started, has no queue to set up, and stops with nothing to do.
pub(super) fn before_configure<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (dpdk, port) = (&bench.dpdk, bench.port);
    same("start", bench.start_code(), -libc::EINVAL)?;
    same("stop", bench.stop_code(), 0)?;
    // SAFETY: the port checks the queue's number before anything else.
    let rx = unsafe { dpdk.rte_eth_rx_queue_setup(port, 0, RING, 0, ptr::null(), bench.pool.as_ptr()) };
    same("rx_queue_setup", rx, -libc::EINVAL)?;
    // SAFETY: as above.
    same("tx_queue_setup", unsafe { dpdk.rte_eth_tx_queue_setup(port, 0, RING, 0, ptr::null()) }, -libc::EINVAL)?;
    let conf = abi::rte_eth_conf::default();
    let configure = |rx| {
        // SAFETY: the port is stopped, and `conf` outlives the call.
        unsafe { dpdk.rte_eth_dev_configure(port, rx, 1, &raw const conf) }
    };
    same("configure with a queue too many", configure(bench.model.queues + 1), -libc::EINVAL)?;
    code("configure", configure(1))?;
    same("start without queues", bench.start_code(), bench.model.no_queues)
}

/// The descriptor counts a queue takes are the driver's: a wrong one is refused at the set-up.
pub(super) fn descriptors<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let conf = abi::rte_eth_conf::default();
    // SAFETY: the port is stopped, and `conf` outlives the call.
    code("configure", unsafe { bench.dpdk.rte_eth_dev_configure(bench.port, 1, 1, &raw const conf) })?;
    for n in [0, 1, 8, 32, 63, 64, 100, 256, 4096, 8160, 8192, 32_768] {
        let wanted = if bench.model.descriptors(n).is_some() { 0 } else { -libc::EINVAL };
        // SAFETY: the port is configured and stopped, and the suite's pool outlives its queues.
        let rx = unsafe { bench.dpdk.rte_eth_rx_queue_setup(bench.port, 0, n, 0, ptr::null(), bench.pool.as_ptr()) };
        // SAFETY: as above.
        let tx = unsafe { bench.dpdk.rte_eth_tx_queue_setup(bench.port, 0, n, 0, ptr::null()) };
        same(&format!("queues of {n} descriptors"), (rx, tx), (wanted, wanted))?;
    }
    Ok(())
}

/// A pool with fewer packets than the queue has descriptors is found out at the start. One
/// driver gives back what it took by then, and the other does once the queue is set up again.
pub(super) fn small_pool<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let pool = bench.new_pool(MempoolSpec {
        name: c"few",
        packets: 100,
        cache: 0,
        private: 0,
        room: 2176,
        node: None,
    })?;
    let mut shape = bench.plain();
    shape.pool = pool.as_ptr();
    same("the queues' set-up", bench.set_up(&shape), Ok(()))?;
    same("start", bench.start_code(), bench.model.small_pool)?;
    let out = pool.in_use();
    // The queue gets the suite's pool, so this one may go.
    same("the queues' set-up", bench.set_up(&bench.plain()), Ok(()))?;
    let kept = if bench.model.strands { 100 } else { 0 };
    same("packets out of the pool, and once the queue is set up again", (out, pool.in_use()), (kept, 0))
}

/// A started port starts again with nothing to do, and is neither configured nor closed.
pub(super) fn started<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let running = bench.start(&bench.plain())?;
    let mut link = abi::rte_eth_link { val64: 0 };
    // SAFETY: the port exists, and `link` is valid for the write.
    code("link", unsafe { bench.dpdk.rte_eth_link_get_nowait(bench.port, &raw mut link) })?;
    let said = (link.link_speed(), link.link_duplex(), link.link_autoneg());
    same("the link", said, (25_000, true, true))?;
    same("start", bench.start_code(), 0)?;
    same("configure", bench.set_up(&bench.plain()), Err(("configure", -libc::EBUSY)))?;
    // SAFETY: the port refuses the queue while it is started.
    let queue = unsafe { bench.dpdk.rte_eth_rx_queue_setup(bench.port, 0, RING, 0, ptr::null(), bench.pool.as_ptr()) };
    same("rx_queue_setup", queue, -libc::EBUSY)?;
    let mtu = if bench.model.mtu_while_started { 0 } else { -libc::EBUSY };
    for to in [1400, 1500] {
        // SAFETY: the port exists.
        same("set_mtu", unsafe { bench.dpdk.rte_eth_dev_set_mtu(bench.port, to) }, mtu)?;
    }
    // SAFETY: a started port refuses to close, and stays as it is.
    same("close", unsafe { bench.dpdk.rte_eth_dev_close(bench.port) }, -libc::EINVAL)?;
    let sent = bench.far_sends(bench.address, 3, 100)?;
    let got: Vec<u32> = running.gets(3, QUIET)?.iter().map(|g| g.number).collect();
    same("frames after all that", got, sent)
}

/// A stop gives back every packet the port held, those it was sending among them, and a burst on
/// a stopped port answers 0.
pub(super) fn stop<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let running = bench.start(&bench.plain())?;
    same("packets out, the port started", bench.pool.in_use() as usize, running.held())?;
    bench.far_sends(bench.address, 5, 100)?;
    let first = running.sends(20, 100)?;
    same("packets taken", first.len(), 20)?;
    bench.rest(QUIET);
    running.stop()?;
    same("a second stop", bench.stop_code(), 0)?;
    let mut packets = [ptr::null_mut(); 4];
    // SAFETY: a stopped port's queue is nobody's, and the call answers 0 there.
    same("a receive", unsafe { bench.dpdk.rx_burst(bench.port, 0, &mut packets) }, 0)?;
    let mut packets = [bench.packet(0, 60)?];
    // SAFETY: as above; the packet stays the suite's.
    let sent = unsafe { bench.dpdk.tx_burst(bench.port, 0, &mut packets) };
    bench.free(&mut packets);
    same("a send", sent, 0)
}

/// A port that was stopped starts again and receives, with no new set-up of its queues.
pub(super) fn restart<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    bench.start(&bench.plain())?.stop()?;
    let running = bench.start_again()?;
    let sent = bench.far_sends(bench.address, 3, 100)?;
    let got: Vec<u32> = running.gets(3, QUIET)?.iter().map(|g| g.number).collect();
    same("frames after a restart", got, sent)?;
    running.stop()
}
