//! A port: what it says of itself, and its life from configured to closed.

use core::{
    ffi::{CStr, c_char, c_int, c_uint},
    slice,
    sync::atomic::Ordering,
};
use std::{collections::BTreeMap, ffi::CString, sync::Arc};

use cleantest_sim::{
    device::Card,
    provider::{Provider, fake},
};
use devlib_dpdk as dpdk;
use devlib_dpdk::abi::{RTE_PKTMBUF_HEADROOM, rte_device, rte_eth_conf, rte_eth_dev_info, rte_eth_rxconf, rte_eth_rxseg, rte_eth_txconf, rte_mempool};

use super::{
    EINVAL, ENODEV, ENOTSUP, Refused, answer_of,
    bursts::{Callbacks, Queues, handle, idle, running},
    card_of, code, held, lcore,
    pools::{give_back, pool_at},
};
use crate::{
    model::{BUFFER_SPLIT, Model, SCATTER, SEVERAL_BUFFERS},
    nic::{Buffer, DpdkNic, Layout, Part},
    pool::{Packet, Pool},
};

/// A live port, as the library holds it.
#[derive(Clone, Debug)]
pub(super) struct Port {
    pub(super) card: Card<DpdkNic>,
    /// Its name, whose address is also the device's: the program is told both.
    name: Arc<CString>,
    model: &'static Model,
    /// The pools of each receive queue that was set up.
    pools: BTreeMap<u16, Vec<Arc<Pool>>>,
    /// The offloads it was configured with, each way.
    offloads: (u64, u64),
    pub(super) queues: Arc<Queues>,
    pub(super) callbacks: Callbacks,
    /// How far its clock is ahead of the world's, in nanoseconds.
    pub(super) ahead: i64,
}

impl Port {
    pub(super) fn new(card: Card<DpdkNic>, pci: &str, model: &'static Model) -> Self {
        let name = CString::new(pci).unwrap_or_default();
        Self {
            card,
            name: Arc::new(name),
            model,
            pools: BTreeMap::new(),
            offloads: (0, 0),
            queues: Arc::default(),
            callbacks: Callbacks::default(),
            ahead: 0,
        }
    }
    pub(super) fn name(&self) -> &CStr {
        &self.name
    }
    pub(super) const fn model(&self) -> &'static Model {
        self.model
    }
    /// The address the program knows the port's device by.
    pub(super) fn device(&self) -> usize {
        Arc::as_ptr(&self.name).addr()
    }
    /// Whose a mapping for the port's device is: the device's own, or the process's.
    pub(super) fn mappings_owner(&self) -> Option<usize> {
        self.model.keeps_interface.then(|| self.device())
    }
    /// Whether the port sends packets of several buffers.
    pub(super) const fn sends_several(&self) -> bool {
        self.offloads.1 & SEVERAL_BUFFERS != 0
    }
    /// Whether a receive queue takes its buffers from `pool`.
    pub(super) fn uses(&self, pool: &Arc<Pool>) -> bool {
        self.pools.values().flatten().any(|p| Arc::ptr_eq(p, pool))
    }
    /// The pools of a receive queue, as its layout numbers them.
    pub(super) fn pools_of(&self, queue: u16) -> &[Arc<Pool>] {
        self.pools.get(&queue).map_or(&[], Vec::as_slice)
    }
}

#[fake(entry = dpdk::rte_eth_dev_count_avail)]
pub(super) extern "C" fn rte_eth_dev_count_avail(e: &Provider<'_>) -> u16 {
    held(e, |l| u16::try_from(l.ports.iter().flatten().count()).unwrap_or(u16::MAX))
}

#[fake(entry = dpdk::rte_eth_dev_get_port_by_name)]
pub(super) unsafe extern "C" fn rte_eth_dev_get_port_by_name(e: &Provider<'_>, name: *const c_char, port_id: *mut u16) -> Result<c_int, Refused> {
    if name.is_null() || port_id.is_null() {
        return Err(EINVAL);
    }
    // SAFETY: the caller's C string.
    let name = unsafe { CStr::from_ptr(name) };
    if name.is_empty() {
        return Err(EINVAL);
    }
    let found = held(e, |l| l.ports.iter().position(|p| p.as_ref().is_some_and(|p| p.name() == name)));
    let number = found.and_then(|i| u16::try_from(i).ok()).ok_or(ENODEV)?;
    // SAFETY: the caller's place for the number.
    unsafe { port_id.write(number) };
    Ok(0)
}

#[fake(entry = dpdk::rte_eth_dev_info_get, on = port_id, refused = no_info)]
pub(super) unsafe extern "C" fn rte_eth_dev_info_get(e: &Provider<'_>, port_id: u16, dev_info: *mut rte_eth_dev_info) -> Result<c_int, Refused> {
    if dev_info.is_null() {
        return Err(EINVAL);
    }
    let Ok(port) = held(e, |l| l.port(port_id).cloned()) else {
        // SAFETY: the caller's place for the answer.
        unsafe { no_info(port_id, dev_info) };
        return Err(ENODEV);
    };
    let (rx, tx) = e.card(port.card, |nic, _| nic.queues());
    let mut info = port.model.info_with(u16::try_from(rx).unwrap_or(0));
    info.device = Arc::as_ptr(&port.name).cast::<rte_device>().cast_mut();
    info.nb_rx_queues = u16::try_from(rx).unwrap_or(u16::MAX);
    info.nb_tx_queues = u16::try_from(tx).unwrap_or(u16::MAX);
    if port.model.keeps_interface {
        info.if_index = c_uint::from(port_id) + 2;
        info.switch_info.name = port.name.as_ptr();
    }
    // SAFETY: the caller's place for the answer.
    unsafe { dev_info.write(info) };
    Ok(0)
}

/// A refused call leaves zeros.
///
/// # Safety
///
/// `dev_info` is null or the caller's place for the answer.
unsafe fn no_info(_: u16, dev_info: *mut rte_eth_dev_info) {
    if !dev_info.is_null() {
        // SAFETY: the caller's place for the answer.
        unsafe { dev_info.write(rte_eth_dev_info::default()) };
    }
}

/// Gives the port its queues and says how it is to work. `ENOTSUP` for what is not simulated:
/// hashing over queues, and interrupts.
#[fake(entry = dpdk::rte_eth_dev_configure, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_dev_configure(e: &Provider<'_>, port_id: u16, nb_rx_queue: u16, nb_tx_queue: u16, eth_conf: *const rte_eth_conf) -> Result<c_int, Refused> {
    let port = held(e, |l| l.port(port_id).cloned())?;
    // SAFETY: the caller's structure.
    let conf = unsafe { eth_conf.as_ref() }.ok_or(EINVAL)?;
    if e.card(port.card, |nic, _| nic.is_started()) {
        return Err(code(libc::EBUSY));
    }
    let (rx_offloads, tx_offloads) = (conf.rxmode.offloads, conf.txmode.offloads);
    if rx_offloads & !port.model.rx_offloads != 0 || tx_offloads & !port.model.tx_offloads != 0 {
        return Err(EINVAL);
    }
    if conf.rx_adv_conf.rss_conf.rss_hf != 0 || conf.intr_conf.bits != 0 {
        return Err(ENOTSUP);
    }
    let mtu = u16::try_from(conf.rxmode.mtu).map_err(|_| EINVAL)?;
    let usual = port.model.info().default_rxportconf.nb_queues;
    let (rx, tx) = if (nb_rx_queue, nb_tx_queue) == (0, 0) { (usual, usual) } else { (nb_rx_queue, nb_tx_queue) };
    answer_of(e.card(port.card, |nic, out| nic.configure((rx, tx), mtu, out.caller())))?;
    held(e, |l| {
        let port = l.port(port_id)?;
        port.offloads = (rx_offloads, tx_offloads);
        port.pools.retain(|queue, _| *queue < rx);
        Ok(0)
    })
}

/// How one pool's buffers take frames of up to `longest` bytes.
fn plain(model: &Model, room: u16, descriptors: usize, longest: u32, may_scatter: bool) -> Result<Layout, Refused> {
    if u32::from(room) < model.smallest_buffer + u32::from(RTE_PKTMBUF_HEADROOM) {
        return Err(EINVAL);
    }
    let first = Part {
        pool: 0,
        headroom: RTE_PKTMBUF_HEADROOM,
        takes: room - RTE_PKTMBUF_HEADROOM,
    };
    let whole = u32::from(first.takes) >= longest;
    if whole || model.chains {
        return Ok(Layout {
            parts: vec![first],
            descriptors,
            exchanges: false,
            chains: !whole,
            startable: true,
        });
    }
    if !may_scatter {
        return Err(code(libc::ENOMEM));
    }
    let next = Part { pool: 0, headroom: 0, takes: room };
    Ok(several(vec![first], next, descriptors, longest))
}

/// Descriptors of several buffers: `last` is repeated until a frame of `longest` fits, and then
/// until their number is a power of two, as the card reads them.
fn several(mut parts: Vec<Part>, last: Part, descriptors: usize, longest: u32) -> Layout {
    let mut takes: u32 = parts.iter().map(|p| u32::from(p.takes)).sum();
    while takes < longest || !parts.len().is_power_of_two() {
        parts.push(last);
        takes += u32::from(last.takes);
    }
    Layout {
        descriptors: (descriptors / parts.len()).max(1),
        parts,
        exchanges: true,
        chains: false,
        startable: true,
    }
}

/// How a queue lays frames out over the pools of `segments`.
fn split(e: &Provider<'_>, model: &Model, segments: &[rte_eth_rxseg], descriptors: usize, longest: u32, may_scatter: bool) -> Result<(Layout, Vec<Arc<Pool>>), Refused> {
    let capa = model.info().rx_seg_capa;
    if segments.len() > usize::from(capa.max_nseg) {
        return Err(EINVAL);
    }
    let (mut pools, mut parts) = (Vec::new(), Vec::new());
    for (i, segment) in segments.iter().enumerate() {
        // SAFETY: the union has one member.
        let segment = unsafe { segment.split };
        if segment.mp.is_null() || segment.offset != 0 && !capa.offset_allowed() {
            return Err(EINVAL);
        }
        if segment.proto_hdr != 0 {
            return Err(ENOTSUP);
        }
        let pool = pool_at(e, segment.mp, "rte_eth_rx_queue_setup").ok_or(EINVAL)?;
        let headroom = segment.offset + if i == 0 { RTE_PKTMBUF_HEADROOM } else { 0 };
        let room = pool.shape().room.checked_sub(headroom).ok_or(EINVAL)?;
        let takes = if segment.length == 0 { room } else { segment.length };
        if takes > room || takes == 0 {
            return Err(EINVAL);
        }
        pools.push(pool);
        parts.push(Part { pool: i, headroom, takes });
    }
    if !model.splits_at_length {
        // The driver takes the queue, and finds at the start that it cannot program it.
        let layout = Layout {
            parts,
            descriptors,
            exchanges: true,
            chains: false,
            startable: false,
        };
        return Ok((layout, pools));
    }
    if !may_scatter {
        return Err(code(libc::ENOMEM));
    }
    let last = *parts.last().ok_or(EINVAL)?;
    Ok((several(parts, last, descriptors, longest), pools))
}

#[fake(entry = dpdk::rte_eth_rx_queue_setup, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_rx_queue_setup(
    e: &Provider<'_>,
    port_id: u16,
    rx_queue_id: u16,
    nb_rx_desc: u16,
    _: c_uint,
    rx_conf: *const rte_eth_rxconf,
    mb_pool: *mut rte_mempool,
) -> Result<c_int, Refused> {
    let port = held(e, |l| l.port(port_id).cloned())?;
    let (longest, allowed) = e.card(port.card, |nic, _| (nic.longest(), nic.sets_up(rx_queue_id, nic.queues().0)));
    answer_of(allowed)?;
    let model = port.model;
    // SAFETY: null, or the caller's structure.
    let conf = unsafe { rx_conf.as_ref() }.copied().unwrap_or_else(|| model.info().default_rxconf);
    if conf.offloads & !port.offloads.0 & !model.rx_queue_offloads != 0 {
        return Err(EINVAL);
    }
    if conf.rx_deferred_start != 0 || conf.rx_nmempool != 0 || conf.share_group != 0 {
        return Err(ENOTSUP);
    }
    let offloads = conf.offloads | port.offloads.0;
    let descriptors = model.descriptors(nb_rx_desc).ok_or(EINVAL)?;
    let may_scatter = offloads & SCATTER != 0;
    let (layout, pools) = if mb_pool.is_null() {
        if offloads & BUFFER_SPLIT == 0 || conf.rx_nseg == 0 || conf.rx_seg.is_null() {
            return Err(EINVAL);
        }
        // SAFETY: the caller's array of `rx_nseg` segments.
        let segments = unsafe { slice::from_raw_parts(conf.rx_seg, conf.rx_nseg.into()) };
        split(e, model, segments, descriptors, longest, may_scatter)?
    } else {
        let pool = pool_at(e, mb_pool, "rte_eth_rx_queue_setup").ok_or(EINVAL)?;
        (plain(model, pool.shape().room, descriptors, longest, may_scatter)?, vec![pool])
    };
    let left = e.card(port.card, |nic, _| nic.set_up_rx(rx_queue_id, layout));
    // SAFETY: packets of the queue that was replaced, which nobody else holds.
    unsafe { give_back(e, &left) };
    held(e, |l| l.port(port_id).map(|p| p.pools.insert(rx_queue_id, pools)))?;
    Ok(0)
}

#[fake(entry = dpdk::rte_eth_tx_queue_setup, on = port_id)]
pub(super) unsafe extern "C" fn rte_eth_tx_queue_setup(e: &Provider<'_>, port_id: u16, tx_queue_id: u16, nb_tx_desc: u16, _: c_uint, tx_conf: *const rte_eth_txconf) -> Result<c_int, Refused> {
    let port = held(e, |l| l.port(port_id).cloned())?;
    answer_of(e.card(port.card, |nic, _| nic.sets_up(tx_queue_id, nic.queues().1)))?;
    // SAFETY: null, or the caller's structure.
    if let Some(conf) = unsafe { tx_conf.as_ref() } {
        if conf.offloads & !port.offloads.1 & !port.model.tx_queue_offloads != 0 {
            return Err(EINVAL);
        }
        if conf.tx_deferred_start != 0 {
            return Err(ENOTSUP);
        }
    }
    let descriptors = port.model.descriptors(nb_tx_desc).ok_or(EINVAL)?;
    e.card(port.card, |nic, _| nic.set_up_tx(tx_queue_id, descriptors));
    Ok(0)
}

/// A packet as a receive descriptor holds it: its whole buffer, where the card reaches it.
///
/// # Safety
///
/// `packet` is a free one, the caller's.
pub(super) unsafe fn buffer_of(e: &Provider<'_>, port: &Port, packet: Packet) -> Buffer {
    // SAFETY: by the contract.
    let m = unsafe { packet.as_ptr().read() };
    Buffer {
        packet,
        place: held(e, |l| l.reached(port, m.buf_iova, m.buf_len.into())),
    }
}

/// The buffers a queue of this layout starts with: all of them, or none where a pool has too few.
/// What was taken by then stays in the queue, or goes back, as the driver does.
fn buffers(e: &Provider<'_>, port: &Port, queue: u16, layout: &Layout) -> Option<Vec<Buffer>> {
    let (pools, lcore) = (port.pools_of(queue), lcore(e));
    let mut taken: Vec<Vec<Packet>> = Vec::new();
    for (i, pool) in pools.iter().enumerate() {
        let needed = layout.needs().filter(|p| *p == i).count();
        // SAFETY: the calling thread's own number.
        if let Some(packets) = unsafe { pool.take(lcore, needed) } {
            taken.push(packets);
        } else {
            if port.model.strands {
                // SAFETY: the calling thread's own number.
                let rest = (0..needed).map_while(|_| unsafe { pool.take(lcore, 1) });
                taken.extend(rest);
                e.card(port.card, |nic, _| nic.strand(queue, taken.concat()));
            } else {
                // SAFETY: free packets, taken just above.
                unsafe { give_back(e, &taken.concat()) };
            }
            return None;
        }
    }
    let mut taken: Vec<_> = taken.into_iter().map(Vec::into_iter).collect();
    let packets = layout.needs().filter_map(|p| taken.get_mut(p)?.next());
    // SAFETY: free packets, taken just above.
    Some(packets.map(|p| unsafe { buffer_of(e, port, p) }).collect())
}

#[fake(entry = dpdk::rte_eth_dev_start, on = port_id)]
pub(super) extern "C" fn rte_eth_dev_start(e: &Provider<'_>, port_id: u16) -> Result<c_int, Refused> {
    let port = held(e, |l| l.port(port_id).cloned())?;
    if e.card(port.card, |nic, _| nic.is_started()) {
        return Ok(0);
    }
    let layouts = e.card(port.card, |nic, _| nic.ready()).map_err(code)?;
    if layouts.iter().any(|l| !l.startable) {
        return Err(code(libc::EIO));
    }
    let mut filled = Vec::new();
    for (queue, layout) in (0..).zip(&layouts) {
        let Some(buffers) = buffers(e, &port, queue, layout) else {
            let packets: Vec<Packet> = filled.into_iter().flatten().map(|b: Buffer| b.packet).collect();
            // SAFETY: free packets, taken for the queues before this one.
            unsafe { give_back(e, &packets) };
            return Err(code(-port.model.small_pool));
        };
        filled.push(buffers);
    }
    let (rx, tx) = e.card(port.card, |nic, out| {
        nic.start(&filled, out);
        nic.queues()
    });
    for (slots, count) in [(&port.queues.rx, rx), (&port.queues.tx, tx)] {
        for (queue, slot) in (0..).zip(slots.iter().take(count)) {
            slot.store(handle(port_id, queue), Ordering::Release);
        }
    }
    write_row(e, port_id, Some(&port));
    Ok(0)
}

/// Writes a port's row of the table the bursts read: the port's queues, or with `None` the
/// functions that answer 0.
fn write_row(e: &Provider<'_>, port: u16, to: Option<&Port>) {
    let rows = e.export::<[dpdk::abi::rte_eth_fp_ops; super::PORTS]>("rte_eth_fp_ops").cast::<dpdk::abi::rte_eth_fp_ops>();
    let row = to.map_or(idle(), |p| running(&p.queues));
    // SAFETY: a port's number is below the table's length.
    let mine = unsafe { rows.add(port.into()) };
    // SAFETY: no burst runs on the port while the program starts, stops or closes it.
    unsafe { mine.write(row) };
}

/// Stops the port: every packet its queues held goes back to its pool.
#[fake(entry = dpdk::rte_eth_dev_stop, on = port_id)]
pub(super) extern "C" fn rte_eth_dev_stop(e: &Provider<'_>, port_id: u16) -> Result<c_int, Refused> {
    let card = card_of(e, port_id)?;
    write_row(e, port_id, None);
    let packets = e.card(card, |nic, _| nic.stop());
    // SAFETY: the port's own packets, which nobody else holds.
    unsafe { give_back(e, &packets) };
    Ok(0)
}

/// Closes the port for good: its number is nobody's from here.
#[fake(entry = dpdk::rte_eth_dev_close, on = port_id)]
pub(super) extern "C" fn rte_eth_dev_close(e: &Provider<'_>, port_id: u16) -> Result<c_int, Refused> {
    let card = card_of(e, port_id)?;
    let left = e.card(card, |nic, _| nic.close()).map_err(code)?;
    // SAFETY: packets of the queues that are gone, which nobody else holds.
    unsafe { give_back(e, &left) };
    held(e, |l| l.ports[usize::from(port_id)] = None);
    Ok(0)
}

#[fake(entry = dpdk::rte_eth_dev_rx_queue_stop, on = port_id)]
pub(super) extern "C" fn rte_eth_dev_rx_queue_stop(e: &Provider<'_>, port_id: u16, rx_queue_id: u16) -> Result<c_int, Refused> {
    let card = card_of(e, port_id)?;
    let packets = e.card(card, |nic, _| nic.stop_rx_queue(rx_queue_id)).map_err(code)?;
    // SAFETY: the queue's own packets.
    unsafe { give_back(e, &packets) };
    Ok(0)
}

#[fake(entry = dpdk::rte_eth_dev_rx_queue_start, on = port_id)]
pub(super) extern "C" fn rte_eth_dev_rx_queue_start(e: &Provider<'_>, port_id: u16, rx_queue_id: u16) -> Result<c_int, Refused> {
    let port = held(e, |l| l.port(port_id).cloned())?;
    let Some(layout) = e.card(port.card, |nic, _| nic.layout_at_start(rx_queue_id)).map_err(code)? else {
        return Ok(0);
    };
    let buffers = buffers(e, &port, rx_queue_id, &layout).ok_or(code(libc::ENOMEM))?;
    answer_of(e.card(port.card, |nic, _| nic.start_rx_queue(rx_queue_id, &buffers)))
}

/// Every port is near every CPU here: -1, for no node in particular.
#[fake(entry = dpdk::rte_eth_dev_socket_id, on = port_id)]
pub(super) extern "C" fn rte_eth_dev_socket_id(_: &Provider<'_>, port_id: u16) -> c_int {
    let _ = port_id;
    -1
}

#[cfg(test)]
mod tests {
    use super::{Model, plain};

    fn model(driver: &[u8]) -> &'static Model {
        Model::of(driver).expect("a model")
    }

    #[test]
    fn a_frame_over_small_buffers_is_laid_out_as_each_driver_does() {
        let mlx5 = plain(model(b"mlx5_pci"), 640, 256, 1518, true).expect("it may scatter");
        let takes: Vec<u16> = mlx5.parts.iter().map(|p| p.takes).collect();
        assert_eq!((takes, mlx5.descriptors), (vec![512, 640, 640, 640], 64));
        let ice = plain(model(b"net_ice"), 1280, 256, 1518, false).expect("it chains descriptors");
        assert_eq!((ice.parts.len(), ice.descriptors, ice.chains), (1, 256, true));
    }

    #[test]
    fn a_buffer_too_small_is_refused_as_each_driver_does() {
        let refused = |driver, room| plain(model(driver), room, 256, 1518, false).err().map(i32::from);
        assert_eq!(refused(b"mlx5_pci", 192), Some(libc::ENOMEM));
        assert_eq!(refused(b"net_ice", 640), Some(libc::EINVAL));
        assert_eq!(refused(b"net_ice", 2176), None);
    }
}
