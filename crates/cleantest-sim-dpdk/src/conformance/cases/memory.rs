//! Memory of the program's own: registered, mapped for the port's device, sent from, and never
//! reached without it.

use core::{
    ffi::c_void,
    ptr,
    sync::atomic::{AtomicU32, Ordering},
};

use cleantest_conformance::{Armed, Stop};
use devlib_dpdk::{abi, codes};
use worldports::{MapFlags, Mapping as _, MappingOf, Os as _, Prot, World};

use crate::conformance::{
    bench::{Bench, PATIENCE, QUIET, Shape, code, require, same},
    frame::{EVERYBODY, frame},
};

/// How much memory a case maps.
pub(super) const BYTES: usize = 2 << 20;
const PAGE: usize = 4096;

/// Fresh memory of the program's own.
pub(super) fn pages<W: World>(w: &W) -> Result<MappingOf<W>, Stop> {
    let pages = w.os().mmap_anon(BYTES, Prot::READ_WRITE, MapFlags::PRIVATE);
    pages.map_err(|e| Stop::Environment(format!("no memory: {e}")))
}

/// What a call that leaves its reason in `rte_errno` answered: the errno, or 0.
fn answer<A: Armed>(bench: &Bench<'_, A>, code: i32) -> i32 {
    if code == 0 { 0 } else { codes::errno(bench.world()).unwrap_or(-1) }
}

/// The program's memory, registered and not yet mapped for a device.
struct Registered<'b, 'r, A: Armed> {
    bench: &'b Bench<'r, A>,
    device: *mut abi::rte_device,
    memory: MappingOf<A::World>,
}

impl<'b, 'r, A: Armed> Registered<'b, 'r, A> {
    fn new(bench: &'b Bench<'r, A>) -> Result<Self, Stop> {
        let memory = pages(bench.world())?;
        // SAFETY: the pages are the case's, and stay mapped until they are unregistered.
        let done = unsafe { bench.dpdk.rte_extmem_register(memory.as_ptr().cast(), BYTES, ptr::null_mut(), 0, PAGE) };
        same("the registration", answer(bench, done), 0)?;
        Ok(Self {
            bench,
            device: bench.info()?.device,
            memory,
        })
    }
    fn at(&self) -> *mut c_void {
        self.memory.as_ptr().cast()
    }
    fn iova(&self) -> u64 {
        self.at().addr() as u64
    }
    fn map(&self) -> i32 {
        // SAFETY: the device is the live port's, and the range is mapped and registered.
        answer(self.bench, unsafe { self.bench.dpdk.rte_dev_dma_map(self.device, self.at(), self.iova(), BYTES) })
    }
    fn unmap(&self) -> i32 {
        // SAFETY: as above; the port uses none of the range any more.
        answer(self.bench, unsafe { self.bench.dpdk.rte_dev_dma_unmap(self.device, self.at(), self.iova(), BYTES) })
    }
    fn register(&self) -> i32 {
        // SAFETY: the pages are the case's, and stay mapped until they are unregistered.
        answer(self.bench, unsafe { self.bench.dpdk.rte_extmem_register(self.at(), BYTES, ptr::null_mut(), 0, PAGE) })
    }
    fn unregister(&self) -> i32 {
        // SAFETY: no device reaches the range any more.
        answer(self.bench, unsafe { self.bench.dpdk.rte_extmem_unregister(self.at(), BYTES) })
    }
}

/// Memory is registered once and then mapped, as often as one likes; what is not registered is
/// not mapped, and what is not there is not taken away.
pub(super) fn map<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let running = bench.start(&bench.plain())?;
    let memory = Registered::new(bench)?;
    same("a second registration", memory.register(), libc::EEXIST)?;
    // A card that maps for itself has two mappings of a range mapped twice. Behind VFIO the second
    // is a record of DPDK's own, which the container no longer bears out once the first is gone.
    let after = if bench.model.mappings == usize::MAX { (0, 0, libc::EINVAL) } else { (0, libc::EIO, libc::EIO) };
    same("the unmapping of what was never mapped", memory.unmap(), libc::EINVAL)?;
    same("the mapping, and a second", (memory.map(), memory.map()), (0, 0))?;
    same("the unmapping, a second and a third", (memory.unmap(), memory.unmap(), memory.unmap()), after)?;
    same("the end of the registration, and a second", (memory.unregister(), memory.unregister()), (0, libc::ENOENT))?;
    same("a mapping of memory that is not registered", memory.map(), libc::EINVAL)?;
    // SAFETY: the call reads no memory.
    same("the address a device is given", unsafe { bench.dpdk.rte_mem_virt2iova(memory.at()) }, memory.iova())?;
    running.stop()
}

/// Counts the buffers that nobody has any more.
///
/// # Safety
///
/// `count` is an `AtomicU32` that outlives every packet it was given for.
unsafe extern "C" fn let_go(_: *mut c_void, count: *mut c_void) {
    // SAFETY: the case's counter, which lives for good.
    unsafe { &*count.cast::<AtomicU32>() }.fetch_add(1, Ordering::Relaxed);
}

/// A packet whose data is frame `number`, at `at` in the program's memory, with the counter its
/// end goes to.
fn attached<A: Armed>(bench: &Bench<'_, A>, at: *mut c_void, number: u32) -> Result<(*mut abi::rte_mbuf, &'static AtomicU32), Stop> {
    let bytes = frame(EVERYBODY, number, 100);
    // SAFETY: the memory is the case's, and longer than a frame.
    unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), at.cast::<u8>(), bytes.len()) };
    let count: &'static AtomicU32 = Box::leak(Box::default());
    let shared = Box::leak(Box::new(abi::rte_mbuf_ext_shared_info {
        free_cb: Some(let_go),
        fcb_opaque: ptr::from_ref(count).cast_mut().cast(),
        refcnt: 1,
    }));
    let packet = bench.packet(number, 60)?;
    // SAFETY: the packet is the suite's alone.
    let m = unsafe { &mut *packet };
    // SAFETY: a fresh packet; the buffer and its record live past its end.
    unsafe { m.attach_extbuf(at, at.addr() as u64, 2048, shared) };
    (m.data_len, m.pkt_len) = (100, 100);
    Ok((packet, count))
}

/// The port sends from the program's memory with no copy, and the program is told when the
/// packet's end lets the memory go.
pub(super) fn send_external<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let running = bench.start(&bench.plain())?;
    let memory = Registered::new(bench)?;
    same("the mapping", memory.map(), 0)?;
    let number = bench.numbers(1).start;
    let (packet, gone) = attached(bench, memory.at(), number)?;
    same("packets taken", running.hand_over(&mut [packet]), 1)?;
    same("the frame at the far end", bench.far_gets(number, 1, 100, PATIENCE)?, vec![(number, 100)])?;
    same("buffers let go before the packet is", gone.load(Ordering::Relaxed), 0)?;
    running.stop()?;
    same("buffers let go after the stop", gone.load(Ordering::Relaxed), 1)?;
    same("the unmapping", memory.unmap(), 0)?;
    same("the end of the registration", memory.unregister(), 0)
}

/// The port receives into a pool whose buffers are the program's memory, and into nothing else.
pub(super) fn receive_external<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const ROOM: u16 = 2176;
    const PACKETS: u32 = 511;
    let memory = Registered::new(bench)?;
    same("the mapping", memory.map(), 0)?;
    let area = abi::rte_pktmbuf_extmem {
        buf_ptr: memory.at(),
        buf_iova: memory.iova(),
        buf_len: BYTES,
        elt_size: ROOM,
    };
    // SAFETY: the range is registered and mapped until the pool is freed, and holds its buffers.
    let pool = unsafe { bench.dpdk.rte_pktmbuf_pool_create_extbuf(c"outside".as_ptr(), PACKETS, 0, 0, ROOM, -1, &raw const area, 1) };
    require(!pool.is_null(), || format!("the pool answered {}", answer(bench, -1)))?;
    let received = receive_into(bench, pool);
    // The queue lets the pool go before it is freed.
    same("the queues' set-up", bench.set_up(&bench.plain()), Ok(()))?;
    // SAFETY: the port is stopped, so every packet is back, and the pool is not used again.
    unsafe { bench.dpdk.rte_mempool_free(pool) };
    let outside = received?.into_iter().find(|at| !(memory.at().addr()..memory.at().addr() + BYTES).contains(at));
    same("a frame outside the program's memory", outside, None)?;
    same("the unmapping", memory.unmap(), 0)?;
    same("the end of the registration", memory.unregister(), 0)
}

/// Where the data of three received frames is.
fn receive_into<A: Armed>(bench: &Bench<'_, A>, pool: *mut abi::rte_mempool) -> Result<Vec<usize>, Stop> {
    let running = bench.start(&Shape { pool, ..bench.plain() })?;
    let sent = bench.far_sends(bench.address, 3, 606)?;
    let got = running.gets(3, PATIENCE)?;
    same("the frames", got.iter().map(|g| g.number).collect::<Vec<_>>(), sent)?;
    Ok(got.iter().flat_map(|g| &g.pieces).map(|p| p.at).collect())
}

/// A packet in memory the card does not reach is taken and never arrives, and the next one does.
pub(super) fn unmapped<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    if !bench.model.keeps_interface {
        return Err(Stop::Owed("nobody has seen what this driver's card does with memory it does not reach".into()));
    }
    let running = bench.start(&bench.plain())?;
    let before = bench.stats()?.oerrors;
    let memory = pages(bench.world())?;
    let number = bench.numbers(1).start;
    let (packet, _) = attached(bench, memory.as_ptr().cast(), number)?;
    same("packets taken", running.hand_over(&mut [packet]), 1)?;
    bench.rest(QUIET);
    let next = running.sends(3, 60)?;
    let got = bench.far_gets(number, 4, 60, QUIET)?;
    same("the frames at the far end", got, next.into_iter().map(|n| (n, 60)).collect())?;
    same("errors counted", bench.stats()?.oerrors - before, 1)?;
    code("the stop", bench.stop_code())?;
    drop(running);
    same("packets out of the pool after the stop", bench.pool.in_use(), 0)
}
