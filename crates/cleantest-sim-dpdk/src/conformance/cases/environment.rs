//! What belongs to no port: the names the library exports, header fields, workers, and pools.

use core::{ffi::c_void, ptr};
use std::ffi::CString;

use cleantest_conformance::{Armed, Stop};
use devlib_dpdk::{Mempool, MempoolSpec, abi, codes, rte_pktmbuf_pool_create};
use worldports::{Call as _, LoadFlags, Loader as _, World as _};

use crate::{
    conformance::bench::{Bench, QUIET, require, same},
    exports::EXPORTS,
};

/// Each function the suite's library offers is found by name in its file, at the version a
/// program names.
pub(super) fn versions<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let loader = bench.world().loader();
    let mut wrong = Vec::new();
    for (file, name, node) in EXPORTS {
        let path = CString::new(file).expect("invariant: a file's name has no zero byte");
        // SAFETY: the suite has the library open already, so nothing is run, and no symbol is
        // called.
        let library = unsafe { loader.open(&path, LoadFlags::standard()) }.map_err(|e| Stop::Environment(format!("{file} does not open: {e}")))?;
        if loader.versioned_symbol(library, name, node).is_none() {
            wrong.push(format!("{name:?} at {node:?} in {file}"));
        }
    }
    require(wrong.is_empty(), || format!("not there: {}", wrong.join(", ")))
}

/// A field is one for all who ask by its name, and another of that name is refused.
pub(super) fn fields<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let dpdk = &bench.dpdk;
    let errno = || codes::errno(bench.world()).unwrap_or(-1);
    let register = |size, align| {
        let field = abi::rte_mbuf_dynfield::new(c"cleantest_field", size, align);
        // SAFETY: the structure outlives the call.
        unsafe { dpdk.rte_mbuf_dynfield_register(&raw const field) }
    };
    let at = register(8, 8);
    require((92..121).contains(&at) && at % 8 == 0, || format!("a field of 8 bytes is at {at}"))?;
    same("the same field again", register(8, 8), at)?;
    same("another field of the name", (register(4, 4), errno()), (-1, libc::EEXIST))?;
    let mut known = abi::rte_mbuf_dynfield::new(c"", 0, 0);
    // SAFETY: a C string, and a place for the answer.
    let found = unsafe { dpdk.rte_mbuf_dynfield_lookup(c"cleantest_field".as_ptr(), &raw mut known) };
    same("the field looked up", (found, known.size, known.align), (at, 8, 8))?;
    // SAFETY: as above.
    let none = unsafe { dpdk.rte_mbuf_dynfield_lookup(c"nobodys_field".as_ptr(), ptr::null_mut()) };
    same("a field nobody registered", (none, errno()), (-1, libc::ENOENT))?;
    let flag = abi::rte_mbuf_dynflag::new(c"cleantest_flag");
    // SAFETY: the structure outlives the call.
    let bit = unsafe { dpdk.rte_mbuf_dynflag_register(&raw const flag) };
    require((23..41).contains(&bit), || format!("a flag is bit {bit}"))
}

/// What the worker runs.
///
/// # Safety
///
/// `number` is an `i32` nobody else uses until the worker is waited for.
unsafe extern "C" fn doubled(number: *mut c_void) -> i32 {
    // SAFETY: the case's number, which it reads after the worker is waited for.
    let number = unsafe { &mut *number.cast::<i32>() };
    *number *= 2;
    *number
}

/// A worker runs what is launched on it, and its answer stays until its next; one that is done
/// takes another whether or not it was waited for.
pub(super) fn worker<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let dpdk = &bench.dpdk;
    // SAFETY: it reads the started environment.
    same("the lcores", unsafe { dpdk.rte_lcore_count() }, 2)?;
    let mut number = 21_i32;
    let arg = (&raw mut number).cast::<c_void>();
    // SAFETY: the worker is the environment's, and the number is waited for below.
    let launch = || unsafe { dpdk.rte_eal_remote_launch(doubled, arg, 1) };
    same("the launch", launch(), 0)?;
    // SAFETY: it waits for the worker, with nothing else to keep.
    same("the answer", unsafe { dpdk.rte_eal_wait_lcore(1) }, 42)?;
    // SAFETY: the worker is done with the number.
    same("the number", unsafe { arg.cast::<i32>().read() }, 42)?;
    // SAFETY: as above.
    same("a second wait", unsafe { dpdk.rte_eal_wait_lcore(1) }, 42)?;
    same("a second launch", launch(), 0)?;
    bench.rest(QUIET);
    same("a third launch, the second not waited for", launch(), 0)?;
    // SAFETY: as above.
    same("the last answer", unsafe { dpdk.rte_eal_wait_lcore(1) }, 168)
}

const SPEC: MempoolSpec<'static> = MempoolSpec {
    name: c"counted",
    packets: 255,
    cache: 32,
    private: 64,
    room: 2176,
    node: None,
};

/// A pool hands out what it has, all of a request or none, counts what is out, and keeps its
/// name to itself.
pub(super) fn pools<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let dpdk = &bench.dpdk;
    let pool = bench.new_pool(SPEC)?;
    let lcore = devlib_dpdk::per_lcore__lcore_id::resolve(bench.world()).map_err(|e| Stop::Failed(format!("the lcore's number: {e}")))?;
    let counts = || {
        // SAFETY: the pool is live.
        let free = unsafe { dpdk.rte_mempool_avail_count(pool.as_ptr()) };
        (free, pool.in_use())
    };
    let mut packets = vec![ptr::null_mut(); 200];
    // SAFETY: the pool is live, and the number is the calling thread's.
    same("200 packets", unsafe { dpdk.alloc_bulk(&lcore, pool.as_ptr(), &mut packets) }, 0)?;
    same("free and out", counts(), (55, 200))?;
    let mut more = vec![ptr::null_mut(); 56];
    // SAFETY: as above.
    let none = unsafe { dpdk.alloc_bulk(&lcore, pool.as_ptr(), &mut more) };
    let refused = none < 0 && counts() == (55, 200);
    // SAFETY: a fresh packet.
    let m = unsafe { packets[0].read() };
    let fresh = (m.data_off, m.buf_len, m.priv_size, m.refcnt, m.nb_segs, m.port, m.pkt_len);
    bench.free(&mut packets);
    require(refused, || format!("56 packets of 55 answered {none}"))?;
    same("a fresh packet", fresh, (128, 2176, 64, 1, 1, u16::MAX, 0))?;
    same("free and out, after", counts(), (255, 0))?;
    let twin = Mempool::new(dpdk, &bench.eal, SPEC).err().and_then(|e| e.error().raw_os_error());
    same("a second pool of the name", twin, Some(libc::EEXIST))?;
    let chunks = pool.chunks(dpdk).map_err(|e| Stop::Failed(format!("the pool's memory: {e}")))?;
    require(!chunks.is_empty(), || "the pool is in no memory".into())
}

/// A pool the world refuses is not made, and the next of its name is.
pub(super) fn pool_refused<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let entry = rte_pktmbuf_pool_create::ENTRY;
    let before = bench.armed.told(entry);
    bench.armed.refuse_next(entry, "ENOMEM");
    let refused = Mempool::new(&bench.dpdk, &bench.eal, SPEC).err().and_then(|e| e.error().raw_os_error());
    same("a refused pool", refused, Some(libc::ENOMEM))?;
    let after = bench.armed.told(entry);
    same("calls refused and made", (after.refused - before.refused, after.succeeded - before.succeeded), (1, 0))?;
    bench.new_pool(SPEC).map(drop)
}
