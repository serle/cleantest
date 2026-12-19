//! Memory for devices: the env layer's own, and the program's once it is registered.

use core::{ffi::c_void, ptr, slice};

use cleantest_conformance::{Armed, Stop};
use devlib_spdk::abi::{SPDK_MALLOC_DMA, SPDK_MALLOC_SHARE, SPDK_VTOPHYS_ERROR};

use crate::conformance::bench::{Bench, Pages, require, same};

/// Allocations are zeroed, aligned as asked, at least to a cache line, and apart.
pub(super) fn own<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let mut all = Vec::new();
    for (len, align) in [(1, 1), (100, 64), (8192, 4096), (4096, 0), (70_000, 1 << 16), (4096, 2 << 20)] {
        let at = bench.allocate(len, align, SPDK_MALLOC_DMA).ok_or_else(|| Stop::Failed(format!("no {len} bytes aligned to {align}")))?;
        // A null alignment, or one below a cache line, is a cache line's.
        same("the alignment", at.addr().get() % align.max(64), 0)?;
        // SAFETY: the allocation's own bytes, which nothing else uses.
        let bytes = unsafe { slice::from_raw_parts_mut(at.as_ptr().cast::<u8>(), len) };
        require(bytes.iter().all(|b| *b == 0), || format!("{len} bytes are not zeroed"))?;
        bytes.fill(0x5a);
        all.push(at);
    }
    all.into_iter().for_each(|at| bench.free(at));
    let again = bench.allocate(8192, 4096, SPDK_MALLOC_DMA).ok_or_else(|| Stop::Failed("no memory after a free".into()))?;
    // SAFETY: as above.
    let zeroed = unsafe { slice::from_raw_parts(again.as_ptr().cast::<u8>(), 8192) }.iter().all(|b| *b == 0);
    bench.free(again);
    require(zeroed, || "memory used before is not zeroed".into())?;
    let shared = bench.allocate(4096, 64, SPDK_MALLOC_SHARE).ok_or_else(|| Stop::Failed("none with the other flag alone".into()))?;
    bench.free(shared);
    // SAFETY: null is allowed.
    unsafe { bench.spdk.spdk_free(ptr::null_mut()) };
    Ok(())
}

/// What cannot be allocated is a null, with no reason.
pub(super) fn refused<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    for (len, align, flags, why) in [
        (4096, 100, SPDK_MALLOC_DMA, "an alignment that is no power of two"),
        (1 << 40, 4096, SPDK_MALLOC_DMA, "a terabyte"),
        (0, 4096, SPDK_MALLOC_DMA, "nothing"),
        (4096, 4096, 0, "no flag"),
    ] {
        require(bench.allocate(len, align, flags).is_none(), || format!("memory for {why}"))?;
    }
    let mut unused = 7;
    // SAFETY: the refusal looked for: `unused` is not null.
    let memory = unsafe { bench.spdk.spdk_zmalloc(4096, 4096, &raw mut unused, -1, SPDK_MALLOC_DMA) };
    same("memory with `unused`", (memory.is_null(), unused), (true, 7))
}

/// `spdk_mem_register` and `spdk_mem_unregister` of `[offset, offset + len)`, as codes.
macro_rules! registrar {
    ($bench:ident, $pages:ident) => {
        (
            // SAFETY: the pages outlive their registration: each case ends what it began, or
            // fails the run.
            |offset: usize, len: usize| unsafe { $bench.spdk.spdk_mem_register($pages.at(offset), len) },
            // SAFETY: no command names the pages.
            |offset: usize, len: usize| unsafe { $bench.spdk.spdk_mem_unregister($pages.at(offset), len) },
        )
    };
}

/// A range is whole pages, is registered once, and is taken back once.
pub(super) fn register<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let pages = Pages::new(2 * Pages::WHOLE);
    let (register, unregister) = registrar!(bench, pages);
    same("a range", register(0, Pages::WHOLE), 0)?;
    same("the range again", register(0, Pages::WHOLE), -libc::EBUSY)?;
    same("a range over its end", register(0, 2 * Pages::WHOLE), -libc::EBUSY)?;
    same("a page inside it", register(4096, 4096), -libc::EBUSY)?;
    same("part of a page", register(Pages::WHOLE, 4097), -libc::EINVAL)?;
    same("a page off the grid", register(Pages::WHOLE + 512, 4096), -libc::EINVAL)?;
    same("nothing", register(Pages::WHOLE, 0), 0)?;
    same("the range taken back", unregister(0, Pages::WHOLE), 0)?;
    same("the range taken back again", unregister(0, Pages::WHOLE), -libc::EINVAL)?;
    same("part of a page taken back", unregister(0, 4097), -libc::EINVAL)?;
    same("the range once more", register(0, Pages::WHOLE), 0)?;
    same("and taken back", unregister(0, Pages::WHOLE), 0)?;
    // The env layer's own memory is known to it already.
    let own = bench.allocate(2 * Pages::WHOLE, Pages::WHOLE, SPDK_MALLOC_DMA).ok_or_else(|| Stop::Failed("no memory".into()))?;
    // SAFETY: the memory is live, and the library refuses the range.
    let code = unsafe { bench.spdk.spdk_mem_register(own.as_ptr(), Pages::WHOLE) };
    bench.free(own);
    same("the env layer's own memory", code, -libc::EBUSY)
}

/// A range goes back as it came: not a part of it, and several that touch together.
pub(super) fn parts<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let pages = Pages::new(4 * Pages::WHOLE);
    let (register, unregister) = registrar!(bench, pages);
    const M2: usize = Pages::WHOLE;
    same("two ranges that touch", (register(0, 2 * M2), register(2 * M2, M2)), (0, 0))?;
    same("the first's end", unregister(M2, M2), -libc::ERANGE)?;
    same("the first's start", unregister(0, M2), -libc::ERANGE)?;
    same("all and more", unregister(0, 4 * M2), -libc::EINVAL)?;
    same("both at once", unregister(0, 3 * M2), 0)?;
    same("either", (unregister(0, 2 * M2), unregister(2 * M2, M2)), (-libc::EINVAL, -libc::EINVAL))
}

/// A device's address for memory is the program's own, as far as the memory goes; a layer
/// that started itself without the PCI bus has none for any.
pub(super) fn translate<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let pages = Pages::new(4 * Pages::WHOLE);
    let (register, unregister) = registrar!(bench, pages);
    const M2: usize = Pages::WHOLE;
    let own = bench.allocate(8192, 4096, SPDK_MALLOC_DMA).ok_or_else(|| Stop::Failed("no memory".into()))?;
    same("a range", register(0, 2 * M2), 0)?;
    let (mine, known) = (bench.translate(own.as_ptr(), 100), bench.translate(pages.at(5000), 100));
    let (over, unknown) = (bench.translate(pages.at(M2), 4 * M2 as u64), bench.translate(pages.at(2 * M2), 100));
    let at = |p: *const c_void| p.addr() as u64;
    let wanted = [(at(own.as_ptr()), 100), (at(pages.at(5000)), 100), (at(pages.at(M2)), M2 as u64)];
    bench.free(own);
    let ended = unregister(0, 2 * M2);
    let after = bench.translate(pages.at(0), 100);
    same("taken back", ended, 0)?;
    if bench.translates {
        same("the env layer's memory, a range's, and one asked past its end", [mine, known, over], wanted)?;
    } else {
        same("no address for any", [mine.0, known.0, over.0], [SPDK_VTOPHYS_ERROR; 3])?;
    }
    same("memory nobody registered, and memory taken back", (unknown.0, after.0), (SPDK_VTOPHYS_ERROR, SPDK_VTOPHYS_ERROR))
}
