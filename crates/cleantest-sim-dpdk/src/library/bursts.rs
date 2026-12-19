//! Receive and transmit: the functions a started port's row names, and the callbacks around them.

use core::{
    ffi::{c_int, c_void},
    ptr::{self, NonNull},
    slice,
    sync::atomic::{AtomicPtr, Ordering},
};
use std::sync::Arc;

use cleantest_sim::provider::{Provider, answer, fake};
use devlib_dpdk as dpdk;
use devlib_dpdk::abi::{RTE_MBUF_F_EXTERNAL, rte_eth_fp_ops, rte_eth_rxtx_callback, rte_ethdev_qdata, rte_mbuf, rte_mbuf_hash, rte_rx_callback_fn, rte_tx_callback_fn};

use super::{
    EINVAL, Library, Port, Refused, held, lcore,
    pools::{give_back, pool_at},
    ports::buffer_of,
    rte_errno,
};
use crate::{
    nic::{Outgoing, Place, Segment},
    pool::Packet,
};

/// How many queues a port may have each way.
const QUEUES: usize = 1024;

/// The flags by which a packet asks the port for work on it: checksums, segmentation, tags.
const ASKS: u64 = ((1 << 20) - 1) << 41;

/// An Ethernet frame, and nothing more said of it.
const ETHERNET: u32 = 1;

type Slots = [AtomicPtr<c_void>; QUEUES];

static NONE: Slots = [const { AtomicPtr::new(ptr::null_mut()) }; QUEUES];

/// The arrays a port's row points to, by queue: what the bursts are given, and the callbacks.
#[derive(Debug)]
pub(super) struct Queues {
    pub(super) rx: Box<Slots>,
    pub(super) tx: Box<Slots>,
    rx_callbacks: Box<Slots>,
    tx_callbacks: Box<Slots>,
}

impl Default for Queues {
    fn default() -> Self {
        let none = || Box::new([const { AtomicPtr::new(ptr::null_mut()) }; QUEUES]);
        Self {
            rx: none(),
            tx: none(),
            rx_callbacks: none(),
            tx_callbacks: none(),
        }
    }
}

const fn data(queues: &Slots, callbacks: &Slots) -> rte_ethdev_qdata {
    rte_ethdev_qdata {
        data: ptr::from_ref(queues).cast::<*mut c_void>().cast_mut(),
        clbk: ptr::from_ref(callbacks).cast::<*mut c_void>().cast_mut(),
    }
}

const fn row(rx: rte_ethdev_qdata, tx: rte_ethdev_qdata, receive: dpdk::abi::eth_rx_burst_t, send: dpdk::abi::eth_tx_burst_t) -> rte_eth_fp_ops {
    rte_eth_fp_ops {
        rxq: rx,
        rx_pkt_burst: Some(receive),
        rx_queue_count: ptr::null_mut(),
        rx_descriptor_status: ptr::null_mut(),
        recycle_rx_descriptors_refill: ptr::null_mut(),
        reserved1: [0; 2],
        txq: tx,
        tx_pkt_burst: Some(send),
        tx_pkt_prepare: ptr::null_mut(),
        tx_descriptor_status: ptr::null_mut(),
        recycle_tx_mbufs_reuse: ptr::null_mut(),
        tx_queue_count: ptr::null_mut(),
        reserved2: [0; 1],
    }
}

/// The row of a port that is not started: both bursts answer 0.
pub(super) const IDLE: rte_eth_fp_ops = row(data(&NONE, &NONE), data(&NONE, &NONE), nothing, nothing);

pub(super) const fn idle() -> rte_eth_fp_ops {
    IDLE
}

/// The row of a started port.
pub(super) const fn running(queues: &Queues) -> rte_eth_fp_ops {
    row(data(&queues.rx, &queues.rx_callbacks), data(&queues.tx, &queues.tx_callbacks), receive, send)
}

/// A queue as its burst function is given it: a number, which nothing reads through.
pub(super) fn handle(port: u16, queue: u16) -> *mut c_void {
    ptr::without_provenance_mut((usize::from(port) << 16 | usize::from(queue)) + 1)
}

fn queue_of(handle: *mut c_void) -> (u16, u16) {
    let number = handle.addr() - 1;
    let [a, b, c, d, ..] = number.to_le_bytes();
    (u16::from_le_bytes([c, d]), u16::from_le_bytes([a, b]))
}

/// The burst of a port that is not started.
///
/// # Safety
///
/// None: it reads nothing. The table's type asks for an unsafe function.
unsafe extern "C" fn nothing(_: *mut c_void, _: *mut *mut rte_mbuf, _: u16) -> u16 {
    0
}

/// The driver's receive function: takes the whole frames of a queue, and gives it new buffers.
///
/// # Safety
///
/// `rxq` is a started port's queue, `pkts` has room for `n`, and no other burst runs on the queue.
unsafe extern "C" fn receive(rxq: *mut c_void, pkts: *mut *mut rte_mbuf, n: u16) -> u16 {
    let (port, queue) = queue_of(rxq);
    answer::<dpdk::rx_burst>(port).run_plain(|e| {
        let Ok(live) = held(e, |l| l.port(port).cloned()) else { return 0 };
        refill(e, &live, queue);
        let mut got = 0;
        while got < n {
            let Some(segments) = next_frame(e, &live, queue) else { break };
            // SAFETY: the packets are out of their descriptors, and the program's from here.
            let Some(head) = (unsafe { fill_in(&segments, port) }) else { break };
            // SAFETY: the caller has room for `n`, and `got` is less.
            let place = unsafe { pkts.add(got.into()) };
            // SAFETY: as above.
            unsafe { place.write(head) };
            got += 1;
        }
        if live.model().refill.looks_again(got.into(), n.into()) {
            refill(e, &live, queue);
        }
        if got == 0 {
            e.nothing_yet();
        }
        got
    })
}

/// Gives a queue the buffers its driver asks the pool for as a burst starts.
fn refill(e: &Provider<'_>, port: &Port, queue: u16) {
    let wanted = e.card(port.card, |nic, _| nic.refill(queue));
    let Some(pool) = port.pools_of(queue).first().filter(|_| wanted > 0) else { return };
    // SAFETY: the calling thread's own number.
    let Some(packets) = (unsafe { pool.take(lcore(e), wanted) }) else {
        return e.card(port.card, |nic, _| nic.refill_failed(wanted));
    };
    // SAFETY: free packets, taken just above.
    let buffers = packets.into_iter().map(|p| unsafe { buffer_of(e, port, p) }).collect();
    e.card(port.card, |nic, _| nic.refilled(queue, buffers));
}

/// Takes the queue's next whole frame, with a new buffer in place of each of its own where the
/// queue works so. A frame that can have none is thrown away, and ends the burst.
fn next_frame(e: &Provider<'_>, port: &Port, queue: u16) -> Option<Vec<Segment>> {
    let pools = e.card(port.card, |nic, _| nic.next_frame(queue))?;
    let mut instead = Vec::new();
    for pool in pools {
        // SAFETY: the calling thread's own number.
        let Some(packets) = (unsafe { port.pools_of(queue).get(pool)?.take(lcore(e), 1) }) else {
            e.card(port.card, |nic, _| nic.drop_frame(queue));
            // SAFETY: free packets, taken just above.
            unsafe { give_back(e, &instead) };
            return None;
        };
        instead.extend(packets);
    }
    // SAFETY: free packets, taken just above.
    let instead = instead.into_iter().map(|p| unsafe { buffer_of(e, port, p) }).collect();
    Some(e.card(port.card, |nic, _| nic.take_frame(queue, instead)))
}

/// Writes the headers of a received frame, and answers its first packet.
///
/// # Safety
///
/// The packets are live, and nobody else's.
unsafe fn fill_in(segments: &[Segment], port: u16) -> Option<*mut rte_mbuf> {
    let mut next = ptr::null_mut();
    for segment in segments.iter().rev() {
        // SAFETY: by the contract.
        let m = unsafe { &mut *segment.packet.as_ptr() };
        (m.data_off, m.data_len, m.port, m.next) = (segment.headroom, segment.len, port, next);
        next = segment.packet.as_ptr();
    }
    // SAFETY: as above.
    let head = unsafe { next.as_mut() }?;
    head.refcnt = 1;
    head.nb_segs = u16::try_from(segments.len()).unwrap_or(u16::MAX);
    head.pkt_len = segments.iter().map(|s| u32::from(s.len)).sum();
    head.ol_flags &= RTE_MBUF_F_EXTERNAL;
    head.packet_type = ETHERNET;
    (head.vlan_tci, head.vlan_tci_outer, head.hash) = (0, 0, rte_mbuf_hash { rss: 0 });
    Some(next)
}

/// The driver's transmit function: hands packets to the card, and gives back those it has sent.
///
/// # Safety
///
/// `txq` is a started port's queue, `pkts` holds `n` packets of the caller's, and no other burst
/// runs on the queue.
unsafe extern "C" fn send(txq: *mut c_void, pkts: *mut *mut rte_mbuf, n: u16) -> u16 {
    let (port, queue) = queue_of(txq);
    answer::<dpdk::tx_burst>(port).run_plain(|e| {
        let Ok(live) = held(e, |l| l.port(port).cloned()) else { return 0 };
        if n == 0 {
            return 0;
        }
        // SAFETY: the caller's array of `n` packets.
        let packets = unsafe { slice::from_raw_parts(pkts, n.into()) };
        // SAFETY: each is a live packet of the caller's.
        let outgoing = packets.iter().map_while(|m| unsafe { outgoing(e, &live, Packet(NonNull::new(*m)?)) }).collect();
        let (taken, sent) = e.card(live.card, |nic, out| nic.transmit(queue, outgoing, out));
        // SAFETY: packets the card is done with, which the port alone held.
        unsafe { give_back(e, &sent) };
        if taken == 0 {
            // A full queue: the program tries again until the card has sent some.
            e.nothing_yet();
        }
        u16::try_from(taken).unwrap_or(u16::MAX)
    })
}

/// A packet as the driver reads it at the burst: where its bytes are. The bytes themselves are
/// read by the card, later. `None`, with a failure of the test, for one that no driver may be
/// given.
///
/// # Safety
///
/// `packet` is a live packet of the caller's, with every packet chained to it.
unsafe fn outgoing(e: &Provider<'_>, port: &Port, packet: Packet) -> Option<Outgoing> {
    let wrong = |why: &str| {
        e.fail(format!("tx_burst: {:p} {why}", packet.as_ptr()));
        None
    };
    let mut places: Option<Vec<Place>> = Some(Vec::new());
    let (mut len, mut descriptors) = (0, 0);
    let mut next = packet.as_ptr();
    // SAFETY: by the contract.
    let head = unsafe { packet.as_ptr().read() };
    while let Some(at) = NonNull::new(next) {
        // SAFETY: by the contract, for a packet of the chain.
        let m = unsafe { at.read() };
        let pool = pool_at(e, m.pool, "tx_burst")?;
        // SAFETY: the calling thread's own number.
        if m.refcnt == 0 || unsafe { pool.has(lcore(e), Packet(at)) } {
            return wrong("is a packet that was given back");
        }
        if m.ol_flags & ASKS != 0 {
            return wrong("asks the card for work on it (a checksum, segments, a tag), which is not simulated");
        }
        let reached = held(e, |l: &mut Library| l.reached(port, m.buf_iova + u64::from(m.data_off), m.data_len.into()));
        match (&mut places, reached) {
            (Some(places), Some(place)) => places.push(place),
            _ => places = None,
        }
        len += usize::from(m.data_len);
        descriptors += 1;
        next = m.next;
    }
    if descriptors != usize::from(head.nb_segs) || len != head.pkt_len as usize {
        return wrong("says another number of buffers, or of bytes, than its chain has");
    }
    if descriptors > 1 && !port.sends_several() {
        return wrong("is in several buffers, which a port configured without RTE_ETH_TX_OFFLOAD_MULTI_SEGS sends the first of");
    }
    if descriptors > port.model().most_segments() {
        return wrong("is in more buffers than the port sends as one frame");
    }
    Some(Outgoing { packet, places, len, descriptors })
}

#[derive(Clone, Copy, Debug)]
enum Function {
    Rx(rte_rx_callback_fn),
    Tx(rte_tx_callback_fn),
}

/// A callback added: the program's pointer is to this.
#[derive(Debug)]
struct Added {
    queue: u16,
    function: Function,
    arg: AtomicPtr<c_void>,
}

/// A port's callbacks, in the order they were added. A removed one stays where it is, as a burst
/// may still be in it.
#[derive(Clone, Debug, Default)]
pub(super) struct Callbacks {
    live: Vec<Arc<Added>>,
    removed: Vec<Arc<Added>>,
}

/// Adds a callback to a queue of a live port.
fn add(e: &Provider<'_>, port_id: u16, queue: u16, function: Function, arg: *mut c_void) -> Result<*const rte_eth_rxtx_callback, Refused> {
    let card = super::card_of(e, port_id).map_err(|_| EINVAL)?;
    let (rx, tx) = e.card(card, |nic, _| nic.queues());
    let of = if matches!(function, Function::Rx(_)) { rx } else { tx };
    if usize::from(queue) >= of {
        return Err(EINVAL);
    }
    let added = Arc::new(Added {
        queue,
        function,
        arg: AtomicPtr::new(arg),
    });
    let at = Arc::as_ptr(&added).cast::<rte_eth_rxtx_callback>();
    held(e, |l| {
        let port = l.port(port_id)?;
        port.callbacks.live.push(added);
        tell(port, queue);
        Ok(at)
    })
}

/// Writes the first callback of a queue each way where the bursts look for one.
fn tell(port: &Port, queue: u16) {
    let first = |rx: bool| {
        let mut mine = port.callbacks.live.iter().filter(|a| a.queue == queue && matches!(a.function, Function::Rx(_)) == rx);
        mine.next().map_or(ptr::null_mut(), |a| Arc::as_ptr(a).cast_mut().cast())
    };
    port.queues.rx_callbacks[usize::from(queue)].store(first(true), Ordering::Release);
    port.queues.tx_callbacks[usize::from(queue)].store(first(false), Ordering::Release);
}

fn remove(e: &Provider<'_>, port_id: u16, queue: u16, callback: *const rte_eth_rxtx_callback, rx: bool) -> Result<c_int, Refused> {
    held(e, |l| {
        let port = l.port(port_id)?;
        let is = |a: &Arc<Added>| a.queue == queue && matches!(a.function, Function::Rx(_)) == rx && Arc::as_ptr(a).addr() == callback.addr();
        let at = port.callbacks.live.iter().position(is).ok_or(EINVAL)?;
        let gone = port.callbacks.live.remove(at);
        port.callbacks.removed.push(gone);
        tell(port, queue);
        Ok(0)
    })
}

#[fake(entry = dpdk::rte_eth_add_rx_callback, on = port_id, convention = rte_errno)]
pub(super) unsafe extern "C" fn rte_eth_add_rx_callback(
    e: &Provider<'_>,
    port_id: u16,
    queue_id: u16,
    function: rte_rx_callback_fn,
    user_param: *mut c_void,
) -> Result<*const rte_eth_rxtx_callback, Refused> {
    add(e, port_id, queue_id, Function::Rx(function), user_param)
}

#[fake(entry = dpdk::rte_eth_add_tx_callback, on = port_id, convention = rte_errno)]
pub(super) unsafe extern "C" fn rte_eth_add_tx_callback(
    e: &Provider<'_>,
    port_id: u16,
    queue_id: u16,
    function: rte_tx_callback_fn,
    user_param: *mut c_void,
) -> Result<*const rte_eth_rxtx_callback, Refused> {
    add(e, port_id, queue_id, Function::Tx(function), user_param)
}

#[fake(entry = dpdk::rte_eth_remove_rx_callback, on = port_id)]
pub(super) extern "C" fn rte_eth_remove_rx_callback(e: &Provider<'_>, port_id: u16, queue_id: u16, user_cb: *const rte_eth_rxtx_callback) -> Result<c_int, Refused> {
    remove(e, port_id, queue_id, user_cb, true)
}

#[fake(entry = dpdk::rte_eth_remove_tx_callback, on = port_id)]
pub(super) extern "C" fn rte_eth_remove_tx_callback(e: &Provider<'_>, port_id: u16, queue_id: u16, user_cb: *const rte_eth_rxtx_callback) -> Result<c_int, Refused> {
    remove(e, port_id, queue_id, user_cb, false)
}

/// The callbacks of one queue, as they are now.
fn callbacks(e: &Provider<'_>, port: u16, queue: u16) -> Vec<Arc<Added>> {
    let all = held(e, |l| l.port(port).map(|p| p.callbacks.live.clone()));
    all.unwrap_or_default().into_iter().filter(|a| a.queue == queue).collect()
}

/// Runs a queue's receive callbacks over what a burst took: each is given what the one before
/// left.
#[fake(entry = dpdk::rte_eth_call_rx_callbacks, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_call_rx_callbacks(e: &Provider<'_>, port_id: u16, queue_id: u16, rx_pkts: *mut *mut rte_mbuf, nb_rx: u16, nb_pkts: u16, _: *mut c_void) -> u16 {
    let mut n = nb_rx;
    for added in callbacks(e, port_id, queue_id) {
        let Function::Rx(function) = added.function else { continue };
        let arg = added.arg.load(Ordering::Relaxed);
        // SAFETY: the program's function, with its argument and the burst's own array.
        n = e.call_program::<dpdk::rte_eth_add_rx_callback, _>(|| unsafe { function(port_id, queue_id, rx_pkts, n, nb_pkts, arg) });
    }
    n
}

#[fake(entry = dpdk::rte_eth_call_tx_callbacks, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_call_tx_callbacks(e: &Provider<'_>, port_id: u16, queue_id: u16, tx_pkts: *mut *mut rte_mbuf, nb_pkts: u16, _: *mut c_void) -> u16 {
    let mut n = nb_pkts;
    for added in callbacks(e, port_id, queue_id) {
        let Function::Tx(function) = added.function else { continue };
        let arg = added.arg.load(Ordering::Relaxed);
        // SAFETY: the program's function, with its argument and the burst's own array.
        n = e.call_program::<dpdk::rte_eth_add_tx_callback, _>(|| unsafe { function(port_id, queue_id, tx_pkts, n, arg) });
    }
    n
}
