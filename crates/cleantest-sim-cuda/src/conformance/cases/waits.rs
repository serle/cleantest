//! Which calls wait for the card, and for what: the question a program with a deadline asks of
//! each.

use core::{ffi::c_void, ptr, time::Duration};

use cleantest_conformance::{Armed, Stop};
use devlib_cuda::abi::{CUcontext, CUmemAllocationHandleType, CUresult, CUstream};

use super::{
    memory::kind,
    refusals::Page,
    work::{Seen, host},
};
use crate::conformance::{
    bench::{APART, Bench, EQUAL, calls, require, told},
    kernels::MODULE,
};

/// How long a stream is held while a call that should wait for it is made.
const HELD: Duration = Duration::from_millis(5);
/// How long one is held while calls that should not wait are made.
const LONG: Duration = Duration::from_millis(300);
/// The calls a stream takes, the one that holds it included, before the next waits for room.
const QUEUE: usize = 1020;

/// Makes `call` while `stream` is held: it succeeds, and no sooner than the stream is let go.
fn waits<A: Armed>(bench: &Bench<'_, A>, stream: CUstream, name: &str, call: impl FnOnce() -> CUresult) -> Result<(), Stop> {
    let hold = bench.hold(stream)?;
    let waited = bench.let_go_after(hold, HELD, |_| told(name, call(), CUresult::SUCCESS))?;
    require(waited, || format!("{name} returned while the stream was held"))
}

/// The calls that wait for work of the context's: one that a program makes between two deadlines
/// misses the second.
pub(super) fn blocking<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let gpu = &bench.gpu;
    let stream = bench.stream(APART)?;
    let s = stream.stream;
    let vram = bench.vram(4096)?;
    let (mut event, mut module, mut free) = (ptr::null_mut(), ptr::null_mut(), 0);
    let mut pinned: *mut c_void = ptr::null_mut();
    let mut plain = vec![0_u8; 4096];
    let page = Page::boxed();
    calls!(gpu;
        cuEventCreate(&raw mut event, 0) => SUCCESS;
        cuMemAlloc_v2(&raw mut free, 4096) => SUCCESS;
        cuMemHostAlloc(&raw mut pinned, 4096, 3) => SUCCESS;
        cuMemHostRegister_v2(page.address(), 4096, 3) => SUCCESS;
    );
    // SAFETY: (of each call) live handles of the case's, each given back once; and memory that
    // outlives the call, which waits for the copy it makes.
    waits(bench, s, "cuStreamSynchronize", || unsafe { gpu.cuStreamSynchronize(s) })?;
    // SAFETY: as above.
    waits(bench, s, "cuCtxSynchronize", || unsafe { gpu.cuCtxSynchronize() })?;
    // SAFETY: as above.
    waits(bench, s, "cuMemFree", || unsafe { gpu.cuMemFree_v2(free) })?;
    // SAFETY: as above.
    waits(bench, s, "cuMemFreeHost", || unsafe { gpu.cuMemFreeHost(pinned) })?;
    // SAFETY: as above.
    waits(bench, s, "cuMemHostUnregister", || unsafe { gpu.cuMemHostUnregister(page.address()) })?;
    // SAFETY: as above.
    waits(bench, s, "cuModuleLoadData", || unsafe { gpu.cuModuleLoadData(&raw mut module, MODULE.as_ptr().cast()) })?;
    // SAFETY: as above.
    waits(bench, s, "cuModuleUnload", || unsafe { gpu.cuModuleUnload(module) })?;
    let to = plain.as_mut_ptr();
    // SAFETY: as above.
    waits(bench, s, "cuMemcpyDtoHAsync to ordinary memory", || unsafe { gpu.cuMemcpyDtoHAsync_v2(to.cast(), vram.at, 4096, s) })?;
    let hold = bench.hold(s)?;
    calls!(gpu; cuEventRecord(event, s) => SUCCESS;);
    let waited = bench.let_go_after(hold, HELD, |_| {
        calls!(gpu; cuEventSynchronize(event) => SUCCESS;);
        Ok(())
    })?;
    calls!(gpu; cuEventDestroy_v2(event) => SUCCESS;);
    require(waited, || "cuEventSynchronize returned before the event".into())
}

/// The calls that only queue, or make something, return while a stream is held.
pub(super) fn prompt<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let gpu = &bench.gpu;
    let (held, other) = (bench.stream(APART)?, bench.stream(APART)?);
    let (s, o) = (held.stream, other.stream);
    let (vram, pinned, stored) = (bench.vram(4096)?, bench.pinned(512)?, bench.word());
    let page = Page::boxed();
    let plain = [0_u8; 64];
    let shared = kind(bench, CUmemAllocationHandleType::NONE);
    let (mut at, mut host_at, mut piece, mut stream, mut event) = (0, ptr::null_mut(), 0, ptr::null_mut(), ptr::null_mut());
    let hold = bench.hold(s)?;
    let waited = bench.let_go_after(hold, LONG, |_| {
        bench.store(s, stored.address, 1)?;
        bench.store(o, stored.address, 2)?;
        calls!(gpu;
            cuMemAlloc_v2(&raw mut at, 4096) => SUCCESS;
            cuMemHostAlloc(&raw mut host_at, 4096, 3) => SUCCESS;
            cuMemHostRegister_v2(page.address(), 4096, 3) => SUCCESS;
            cuMemCreate(&raw mut piece, 2 << 20, &raw const shared, 0) => SUCCESS;
            cuStreamCreate(&raw mut stream, APART) => SUCCESS;
            cuStreamDestroy_v2(stream) => SUCCESS;
            cuEventCreate(&raw mut event, 0) => SUCCESS;
            cuEventRecord(event, s) => SUCCESS;
            cuStreamWaitEvent(o, event, 0) => SUCCESS;
            cuEventDestroy_v2(event) => SUCCESS;
            cuMemcpyHtoDAsync_v2(vram.at, plain.as_ptr().cast(), 64, s) => SUCCESS;
            cuMemcpyDtoHAsync_v2(pinned.data(), vram.at, 4096, s) => SUCCESS;
            cuMemsetD8Async(vram.at, 0, 4096, s) => SUCCESS;
            cuMemcpyHtoD_v2(vram.at, plain.as_ptr().cast(), 64) => SUCCESS;
            cuStreamSynchronize(stream_with_nothing(bench)?) => SUCCESS;
        );
        Ok(())
    })?;
    calls!(gpu;
        cuCtxSynchronize() => SUCCESS;
        cuMemFree_v2(at) => SUCCESS;
        cuMemFreeHost(host_at) => SUCCESS;
        cuMemHostUnregister(page.address()) => SUCCESS;
        cuMemRelease(piece) => SUCCESS;
    );
    require(!waited, || "one of the calls waited for the held stream".into())
}

/// The null stream, which waits for no stream made apart.
fn stream_with_nothing<A: Armed>(_: &Bench<'_, A>) -> Result<CUstream, Stop> {
    Ok(ptr::null_mut())
}

/// A stream takes so many calls and the next waits for room; a function of the program's takes
/// none.
pub(super) fn queue_full<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let stream = bench.stream(APART)?;
    let seen = Seen::leaked();
    let vram = bench.vram(64)?;
    let hold = bench.hold(stream.stream)?;
    let mut taken = 0;
    bench.let_go_after(hold, LONG, |let_go| {
        for _ in 0..1500 {
            calls!(bench.gpu; cuLaunchHostFunc(stream.stream, Some(host), seen.data()) => SUCCESS;);
        }
        while !let_go() && taken < 5 * QUEUE {
            calls!(bench.gpu; cuMemsetD8Async(vram.at, 0, 64, stream.stream) => SUCCESS;);
            if !let_go() {
                taken += 1;
            }
        }
        Ok(())
    })?;
    calls!(bench.gpu; cuStreamSynchronize(stream.stream) => SUCCESS;);
    // The wait that holds the stream is one of them.
    require(taken + 1 == QUEUE, || format!("a held stream took {} calls, not {QUEUE}", taken + 1))?;
    let ran = seen.ran.load(core::sync::atomic::Ordering::SeqCst);
    require(ran == 1500, || format!("{ran} of 1500 functions were called"))
}

/// Destroying a context waits for its streams and takes it from the thread; the one beneath is
/// current again.
pub(super) fn context_destroyed<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (mut context, mut now, mut stream): (CUcontext, CUcontext, CUstream) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    let gate = bench.word();
    calls!(bench.gpu;
        cuCtxCreate_v2(&raw mut context, 0, bench.device) => SUCCESS;
        cuStreamCreate(&raw mut stream, APART) => SUCCESS;
        cuStreamWaitValue64_v2(stream, gate.address, 1, EQUAL) => SUCCESS;
    );
    let hold = crate::conformance::bench::Hold::at(gate);
    let waited = bench.let_go_after(hold, HELD, |_| {
        calls!(bench.gpu; cuCtxDestroy_v2(context) => SUCCESS;);
        Ok(())
    })?;
    calls!(bench.gpu; cuCtxGetCurrent(&raw mut now) => SUCCESS;);
    require(waited, || "the context was destroyed while its stream was held".into())?;
    require(now == bench.context, || format!("{now:p} is current, not {:p}", bench.context))
}
