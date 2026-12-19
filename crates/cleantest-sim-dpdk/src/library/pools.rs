//! Pools made, counted and freed, and packets given back.

use core::{
    ffi::{CStr, c_char, c_int, c_uint, c_void},
    ptr::{self, NonNull},
    slice,
};
use std::sync::Arc;

use cleantest_sim::provider::{Provider, fake};
use devlib_dpdk as dpdk;
use devlib_dpdk::abi::{RTE_MBUF_F_EXTERNAL, RTE_MEMPOOL_CACHE_MAX_SIZE, rte_mbuf, rte_mempool, rte_mempool_mem_cb_t, rte_mempool_memhdr, rte_pktmbuf_extmem};

use super::{EINVAL, Refused, code, eal_file, held, lcore, rte_errno};
use crate::pool::{Packet, Pool, Shape};

/// A packet whose data is another packet's.
const INDIRECT: u64 = 1 << 62;
/// The longest name of a pool.
const NAME: usize = 25;

/// Makes a pool, in pages every card reaches.
fn create(e: &Provider<'_>, name: &CStr, shape: Shape, socket: c_int, pinned: &[*mut c_void]) -> Result<*mut rte_mempool, Refused> {
    let cache_fits = shape.cache <= RTE_MEMPOOL_CACHE_MAX_SIZE && u64::from(shape.cache) * 3 / 2 <= u64::from(shape.packets);
    if shape.packets == 0 || !cache_fits || !shape.private.is_multiple_of(8) {
        return Err(EINVAL);
    }
    if name.count_bytes() > NAME {
        return Err(code(libc::ENAMETOOLONG));
    }
    if !held(e, |l| l.environment.is_started()) {
        e.fail("a pool is made before rte_eal_init, or after rte_eal_cleanup");
        return Err(EINVAL);
    }
    if held(e, |l| l.pools.values().any(|p| p.name().as_bytes() == name.to_bytes())) {
        return Err(code(libc::EEXIST));
    }
    let memory = eal_file(e).memories().map_memory(&format!("pool {}", name.to_string_lossy()), shape.bytes());
    let pool = Pool::new(memory, name, shape, socket, pinned);
    let at = pool.as_ptr();
    held(e, |l| l.pools.insert(at.addr(), pool));
    Ok(at)
}

#[fake(entry = dpdk::rte_pktmbuf_pool_create, convention = rte_errno)]
pub(super) unsafe extern "C" fn rte_pktmbuf_pool_create(
    e: &Provider<'_>,
    name: *const c_char,
    n: c_uint,
    cache_size: c_uint,
    priv_size: u16,
    data_room_size: u16,
    socket_id: c_int,
) -> Result<*mut rte_mempool, Refused> {
    if name.is_null() {
        return Err(EINVAL);
    }
    let shape = Shape {
        packets: n,
        cache: cache_size,
        private: priv_size,
        room: data_room_size,
        pinned: false,
    };
    // SAFETY: the caller's C string.
    create(e, unsafe { CStr::from_ptr(name) }, shape, socket_id, &[])
}

/// Makes a pool whose buffers are cut from memory the program names: the headers alone are the
/// library's.
#[fake(entry = dpdk::rte_pktmbuf_pool_create_extbuf, convention = rte_errno)]
pub(super) unsafe extern "C" fn rte_pktmbuf_pool_create_extbuf(
    e: &Provider<'_>,
    name: *const c_char,
    n: c_uint,
    cache_size: c_uint,
    priv_size: u16,
    data_room_size: u16,
    socket_id: c_int,
    ext_mem: *const rte_pktmbuf_extmem,
    ext_num: c_uint,
) -> Result<*mut rte_mempool, Refused> {
    if name.is_null() || ext_mem.is_null() || ext_num == 0 {
        return Err(EINVAL);
    }
    // SAFETY: the caller's array of `ext_num` ranges.
    let ranges = unsafe { slice::from_raw_parts(ext_mem, ext_num as usize) };
    if ranges.iter().any(|r| r.elt_size == 0 || r.elt_size < data_room_size || r.buf_ptr.is_null()) {
        return Err(EINVAL);
    }
    if ranges.iter().any(|r| r.buf_iova != r.buf_ptr.addr() as u64) {
        e.fail("a pool over memory a device knows by another address is not simulated");
        return Err(EINVAL);
    }
    let buffers = ranges.iter().flat_map(|r| {
        let each = usize::from(r.elt_size);
        (0..r.buf_len / each).map(move |i| r.buf_ptr.wrapping_byte_add(i * each))
    });
    let pinned: Vec<*mut c_void> = buffers.take(n as usize).collect();
    if pinned.len() < n as usize {
        return Err(EINVAL);
    }
    let shape = Shape {
        packets: n,
        cache: cache_size,
        private: priv_size,
        room: data_room_size,
        pinned: true,
    };
    // SAFETY: the caller's C string.
    create(e, unsafe { CStr::from_ptr(name) }, shape, socket_id, &pinned)
}

/// The pool at `mp`. An address that is none's fails the test.
pub(super) fn pool_at(e: &Provider<'_>, mp: *const rte_mempool, call: &str) -> Option<Arc<Pool>> {
    let found = held(e, |l| l.pools.get(&mp.addr()).cloned());
    if found.is_none() {
        e.fail(format!("{call} was given {mp:p}, which is no live pool"));
    }
    found
}

/// Frees a pool, whose pages nobody reaches from here. One that a started port receives into
/// fails the test and stays, so that the test ends with that and not with a crash.
#[fake(entry = dpdk::rte_mempool_free, on = mp)]
pub(super) extern "C" fn rte_mempool_free(e: &Provider<'_>, mp: *mut rte_mempool) {
    if mp.is_null() {
        return;
    }
    let Some(pool) = pool_at(e, mp, "rte_mempool_free") else { return };
    let users: Vec<_> = held(e, |l| l.ports.iter().flatten().filter(|p| p.uses(&pool)).map(|p| p.card).collect());
    if users.into_iter().any(|card| e.card(card, |nic, _| nic.is_started())) {
        e.fail(format!("rte_mempool_free: a started port receives into the pool `{}`", pool.name()));
        return;
    }
    held(e, |l| l.pools.remove(&mp.addr()));
    pool.memory().retire();
}

#[fake(entry = dpdk::rte_mempool_avail_count, on = mp)]
pub(super) extern "C" fn rte_mempool_avail_count(e: &Provider<'_>, mp: *const rte_mempool) -> c_uint {
    let pool = pool_at(e, mp, "rte_mempool_avail_count");
    pool.map_or(0, |p| c_uint::try_from(p.free()).unwrap_or(c_uint::MAX))
}

#[fake(entry = dpdk::rte_mempool_in_use_count, on = mp)]
pub(super) extern "C" fn rte_mempool_in_use_count(e: &Provider<'_>, mp: *const rte_mempool) -> c_uint {
    let pool = pool_at(e, mp, "rte_mempool_in_use_count");
    pool.map_or(0, |p| p.shape().packets.saturating_sub(u32::try_from(p.free()).unwrap_or(0)))
}

/// Calls the program with each piece of memory the pool's packets are in: one, here.
#[fake(entry = dpdk::rte_mempool_mem_iter, on = mp)]
pub(super) unsafe extern "C" fn rte_mempool_mem_iter(e: &Provider<'_>, mp: *mut rte_mempool, mem_cb: rte_mempool_mem_cb_t, mem_cb_arg: *mut c_void) -> u32 {
    let Some(pool) = pool_at(e, mp, "rte_mempool_mem_iter") else { return 0 };
    let (addr, len) = pool.objects();
    let mut chunk = rte_mempool_memhdr {
        mp,
        addr,
        iova: addr.addr() as u64,
        len,
        ..Default::default()
    };
    // SAFETY: the program's function and its argument; the piece lives through the call.
    e.call_program::<dpdk::rte_mempool_mem_iter, _>(|| unsafe { mem_cb(mp, mem_cb_arg, &raw mut chunk, 0) });
    1
}

/// Gives packets back, each with every packet chained to it. Null ones are skipped.
#[fake(entry = dpdk::rte_pktmbuf_free_bulk)]
pub(super) unsafe extern "C" fn rte_pktmbuf_free_bulk(e: &Provider<'_>, mbufs: *mut *mut rte_mbuf, count: c_uint) {
    if count == 0 {
        return;
    }
    // SAFETY: the caller's array of `count` packets.
    let packets = unsafe { slice::from_raw_parts(mbufs, count as usize) };
    let packets: Vec<Packet> = packets.iter().filter_map(|m| NonNull::new(*m)).map(Packet).collect();
    // SAFETY: the packets are the caller's to give back.
    unsafe { give_back(e, &packets) };
}

/// Takes one use of a packet away: the packet, if it was the last, ready to be taken again.
///
/// # Safety
///
/// `packet` is a live pool's, and one use of it is the caller's.
unsafe fn let_go(e: &Provider<'_>, pool: &Pool, packet: Packet) -> Option<Packet> {
    // SAFETY: by the contract, the header is live.
    let head = unsafe { packet.as_ptr().read() };
    let (uses, flags) = (head.refcnt, head.ol_flags);
    if uses == 0 {
        e.fail(format!("a packet of the pool `{}` was given back with no use left", pool.name()));
        return None;
    }
    if uses > 1 {
        // SAFETY: as above; one use is the caller's to take away.
        unsafe { (*packet.as_ptr()).refcnt = uses - 1 };
        return None;
    }
    if flags & INDIRECT != 0 {
        e.fail("packets whose data is another packet's are not simulated");
        return None;
    }
    if flags & RTE_MBUF_F_EXTERNAL != 0 && !pool.shape().pinned {
        // SAFETY: the last use is the caller's, so nobody else reads or writes the packet.
        unsafe { detach(e, pool, packet) };
    }
    // SAFETY: the last use is the caller's.
    let m = unsafe { &mut *packet.as_ptr() };
    (m.nb_segs, m.next) = (1, ptr::null_mut());
    Some(packet)
}

/// Takes the program's buffer off a packet, and tells the program when nobody has it any more.
///
/// # Safety
///
/// `packet` has a buffer attached, and the caller has its only use.
unsafe fn detach(e: &Provider<'_>, pool: &Pool, packet: Packet) {
    // SAFETY: by the contract.
    let m = unsafe { packet.as_ptr().read() };
    // SAFETY: a packet with a buffer attached names the buffer's shared record.
    let shared = unsafe { &mut *m.shinfo };
    shared.refcnt = shared.refcnt.saturating_sub(1);
    let last = (shared.refcnt == 0).then_some(shared.free_cb).flatten();
    let opaque = shared.fcb_opaque;
    if let Some(free) = last {
        // SAFETY: the buffer's last use is gone, which is when the program's function is called.
        e.call_program::<dpdk::rte_pktmbuf_free_bulk, _>(|| unsafe { free(m.buf_addr, opaque) });
    }
    // SAFETY: the contract.
    unsafe { pool.detach(packet) };
}

/// Gives packets back to their pools, each with every packet chained to it.
///
/// # Safety
///
/// Each packet is a live one, whose use is the caller's to give back.
pub(super) unsafe fn give_back(e: &Provider<'_>, packets: &[Packet]) {
    let mut free: Vec<(Arc<Pool>, Vec<Packet>)> = Vec::new();
    for head in packets {
        let mut next = Some(*head);
        while let Some(packet) = next {
            // SAFETY: a packet of a chain is live until it is given back, just below.
            let m = unsafe { packet.as_ptr().read() };
            let (pool, after) = (m.pool, m.next);
            next = NonNull::new(after).map(Packet);
            let at = match free.iter().position(|(p, _)| p.as_ptr() == pool) {
                Some(at) => at,
                None => {
                    let Some(pool) = pool_at(e, pool, "a packet given back") else { return };
                    free.push((pool, Vec::new()));
                    free.len() - 1
                }
            };
            // SAFETY: the contract, for this packet of the chain.
            let gone = unsafe { let_go(e, &free[at].0, packet) };
            free[at].1.extend(gone);
        }
    }
    let lcore = lcore(e);
    for (pool, packets) in free {
        // SAFETY: the calling thread's own number.
        if let Err(packet) = unsafe { pool.put(lcore, &packets) } {
            e.fail(format!("the packet {:p} was given back to the pool `{}`, which has it already", packet.as_ptr(), pool.name()));
        }
    }
}
