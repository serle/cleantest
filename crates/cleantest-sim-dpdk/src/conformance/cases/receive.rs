//! The receive side: frames in the order they were sent, whose frames a port takes, when its
//! driver takes new buffers, and what becomes of frames it has none for.

use core::{ptr, time::Duration};

use cleantest_conformance::{Armed, Stop};
use devlib_dpdk::{MempoolSpec, abi};

use crate::conformance::{
    bench::{Bench, Got, PATIENCE, QUIET, RING, Running, code, require, same},
    frame::EVERYBODY,
};

/// A group's address.
const GROUP: [u8; 6] = [0x01, 0x00, 0x5e, 1, 2, 3];

fn numbers(got: &[Got]) -> Vec<u32> {
    got.iter().map(|g| g.number).collect()
}

/// Frames come in order, each in one buffer behind its headroom, whole and unchanged.
pub(super) fn receive<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let running = bench.start(&bench.plain())?;
    let before = bench.stats()?;
    let mut bytes = 0;
    for len in [60, 61, 606, 1514] {
        let sent = bench.far_sends(bench.address, 5, len)?;
        let got = running.gets(5, PATIENCE)?;
        same("the frames", numbers(&got), sent)?;
        for g in &got {
            let pieces: Vec<_> = g.pieces.iter().map(|p| (p.pool, p.offset, usize::from(p.len))).collect();
            same("a frame's buffers", pieces, vec![(bench.pool.as_ptr(), 128, len)])?;
        }
        bytes += 5 * len as u64;
    }
    let after = bench.stats()?;
    same("frames and bytes counted", (after.ipackets - before.ipackets, after.ibytes - before.ibytes), (20, bytes))?;
    running.stop()
}

/// How many of two frames to `to` come.
fn takes<A: Armed>(running: &Running<'_, '_, A>, to: [u8; 6]) -> Result<usize, Stop> {
    running.bench.far_sends(to, 2, 100)?;
    running.gets(2, QUIET).map(|got| got.len())
}

/// A port takes its own frames and everybody's, and others only while it is told to.
pub(super) fn addresses<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (dpdk, port) = (&bench.dpdk, bench.port);
    let running = bench.start(&bench.plain())?;
    let mut other = bench.address;
    other[5] ^= 0x55;
    same("frames to everybody", takes(&running, EVERYBODY)?, 2)?;
    same("frames to another card", takes(&running, other)?, 0)?;
    same("frames to a group", takes(&running, GROUP)?, 0)?;

    // SAFETY: the port exists.
    code("promiscuous_enable", unsafe { dpdk.rte_eth_promiscuous_enable(port) })?;
    bench.rest(QUIET);
    let all = takes(&running, other);
    // SAFETY: as above.
    code("promiscuous_disable", unsafe { dpdk.rte_eth_promiscuous_disable(port) })?;
    same("frames to another card, promiscuous", all?, 2)?;

    // SAFETY: as above.
    code("allmulticast_enable", unsafe { dpdk.rte_eth_allmulticast_enable(port) })?;
    bench.rest(QUIET);
    let groups = takes(&running, GROUP);
    let others = takes(&running, other);
    // SAFETY: as above.
    code("allmulticast_disable", unsafe { dpdk.rte_eth_allmulticast_disable(port) })?;
    same("frames to a group and to another card, every group's taken", (groups?, others?), (2, 0))?;
    bench.rest(QUIET);
    same("frames to another card and to a group, after", (takes(&running, other)?, takes(&running, GROUP)?), (0, 0))
}

/// A driver with a list of groups takes the frames of those on it; another refuses the list.
pub(super) fn multicast_list<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let running = bench.start(&bench.plain())?;
    let set = |group: Option<abi::rte_ether_addr>| {
        let n = group.is_some().into();
        let mut list: Vec<abi::rte_ether_addr> = group.into_iter().collect();
        // SAFETY: the list is as long as it is said to be.
        unsafe { bench.dpdk.rte_eth_dev_set_mc_addr_list(bench.port, list.as_mut_ptr(), n) }
    };
    let group = abi::rte_ether_addr { addr_bytes: GROUP };
    if !bench.model.multicast_list {
        return same("the list", set(Some(group)), -libc::ENOTSUP);
    }
    code("the list", set(Some(group)))?;
    bench.rest(QUIET);
    let on = takes(&running, GROUP);
    code("an empty list", set(None))?;
    same("frames to a group on the list", on?, 2)?;
    bench.rest(QUIET);
    same("frames to it, off the list", takes(&running, GROUP)?, 0)
}

/// A driver takes new buffers from the pool only when enough descriptors are used, and as many
/// as its rule says.
pub(super) fn refill<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let running = bench.start(&bench.plain())?;
    for batch in 0..6 {
        let sent = bench.far_sends(bench.address, 30, 100)?;
        // All of them there, so that one burst takes them: a driver may look in the middle of one.
        bench.rest(QUIET);
        same("the frames", numbers(&running.gets(30, PATIENCE)?), sent)?;
        same(&format!("packets the port holds after {} frames", 30 * (batch + 1)), bench.pool.in_use() as usize, running.held())?;
    }
    running.stop()
}

/// Frames nobody takes fill the descriptors, and those after are lost: the first are kept, and
/// the port goes on once they are taken.
pub(super) fn overrun<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const SENT: u32 = 600;
    let running = bench.start(&bench.plain())?;
    let before = bench.stats()?;
    let room = running.held() - bench.model.idle_descriptors;
    let sent = bench.far_sends(bench.address, SENT, 100)?;
    bench.rest(Duration::from_millis(300));
    same("the frames kept", numbers(&running.gets(SENT as usize, QUIET)?), sent[..room].to_vec())?;
    let after = bench.stats()?;
    let counted = (after.ipackets - before.ipackets, after.imissed - before.imissed, after.ibytes - before.ibytes);
    let (room, all) = (room as u64, u64::from(SENT));
    let wanted = if bench.model.counts_missed { (room, all - room, all * 100) } else { (room, 0, room * 100) };
    same("frames taken, missed, and bytes", counted, wanted)?;
    let sent = bench.far_sends(bench.address, 3, 100)?;
    same("the frames after", numbers(&running.gets(3, PATIENCE)?), sent)?;
    running.stop()
}

/// A pool with no packet left stops the refills and nothing else: the frames that have a
/// descriptor come, and once packets are back the port goes on.
pub(super) fn empty_pool<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let pool = bench.new_pool(MempoolSpec {
        name: c"exact",
        packets: RING.into(),
        cache: 0,
        private: 0,
        room: 2176,
        node: None,
    })?;
    let mut shape = bench.plain();
    shape.pool = pool.as_ptr();
    let running = bench.start(&shape)?;
    let before = bench.stats()?;
    let sent = bench.far_sends(bench.address, 100, 100)?;
    // Held, not given back.
    let mut kept = Vec::new();
    let mut take = |wanted: usize| {
        bench.poll(QUIET, || {
            let (packets, n) = running.burst::<32>(0);
            kept.extend_from_slice(&packets[..n]);
            (kept.len() >= wanted).then_some(())
        });
        kept.len()
    };
    let came = take(sent.len());
    let empties = take(sent.len() + 1);
    bench.free(&mut kept);
    same("the frames that had a descriptor", (came, empties), (100, 100))?;
    let failed = bench.stats()?.rx_nombuf - before.rx_nombuf;
    require(failed > 0, || "no refill is counted as failed".into())?;
    let sent = bench.far_sends(bench.address, 3, 100)?;
    same("the frames after", numbers(&running.gets(3, PATIENCE)?), sent)?;
    drop(running);
    same("packets out of the pool after the stop", pool.in_use(), 0)?;
    same("the queues' set-up", bench.set_up(&bench.plain()), Ok(()))
}

/// One queue of a started port stops where the driver can: what comes meanwhile is lost.
pub(super) fn queue_stop<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let running = bench.start(&bench.plain())?;
    let stop = |queue| {
        // SAFETY: no burst runs on the queue: the suite has one thread.
        unsafe { bench.dpdk.rte_eth_dev_rx_queue_stop(bench.port, queue) }
    };
    same("the stop of a queue that is not there", stop(7), -libc::EINVAL)?;
    if !bench.model.stops_queue {
        same("the stop", stop(0), -libc::EINVAL)?;
        let sent = bench.far_sends(bench.address, 3, 100)?;
        return same("the frames", numbers(&running.gets(3, PATIENCE)?), sent);
    }
    code("the stop", stop(0))?;
    same("packets the port holds, its queue stopped", bench.pool.in_use(), 0)?;
    let mut none = [ptr::null_mut(); 4];
    // SAFETY: a stopped queue answers 0.
    same("a receive", unsafe { bench.dpdk.rx_burst(bench.port, 0, &mut none) }, 0)?;
    bench.far_sends(bench.address, 3, 100)?;
    bench.rest(QUIET);
    // SAFETY: the port is started, and the queue was set up.
    code("the start", unsafe { bench.dpdk.rte_eth_dev_rx_queue_start(bench.port, 0) })?;
    same("the frames sent meanwhile", running.gets(3, QUIET)?.len(), 0)?;
    let sent = bench.far_sends(bench.address, 3, 100)?;
    same("the frames after", numbers(&running.gets(3, PATIENCE)?), sent)
}
