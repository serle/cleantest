//! What needs a process to itself: the library before it is started, and after a kernel crashed.

use core::{ffi::c_void, ptr, sync::atomic::Ordering, time::Duration};

use cleantest_conformance::{Armed, Stop};
use devlib_cuda::abi::{CUmemAllocationHandleType, CUresult};
use worldports::{Clock as _, World};

use super::{
    memory::{Piece, kind},
    work::{Seen, callback, host},
};
use crate::conformance::bench::{APART, Bench, PATIENCE, calls, require};

/// An address no allocation is at.
const NOWHERE: u64 = 0x1000;
/// The least time the driver was seen to take to notice; measured 140 to 290 ms.
const SILENT: Duration = Duration::from_millis(50);

/// Every call but the getter's says that the library is not started, until it is.
pub(in crate::conformance) fn not_started<A: Armed>(armed: &A) -> Result<(), Stop> {
    let gpu = Bench::bind(armed)?;
    let (mut count, mut device, mut context) = (9, devlib_cuda::abi::CUdevice(9), ptr::null_mut());
    calls!(gpu;
        cuDeviceGetCount(&raw mut count) => NOT_INITIALIZED;
        cuDeviceGet(&raw mut device, 0) => NOT_INITIALIZED;
        cuDevicePrimaryCtxRetain(&raw mut context, devlib_cuda::abi::CUdevice(0)) => NOT_INITIALIZED;
        cuStreamQuery(ptr::null_mut()) => NOT_INITIALIZED;
        cuCtxSynchronize() => NOT_INITIALIZED;
        cuInit(1) => INVALID_VALUE;
        cuDeviceGetCount(&raw mut count) => NOT_INITIALIZED;
    );
    Ok(())
}

/// A kernel that stores nowhere crashes unheard; a while later every working call says so, on
/// any stream, for good. What was behind it is dropped, but for a callback, which is told.
pub(in crate::conformance) fn crash<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let gpu = &bench.gpu;
    let (stream, other) = (bench.stream(APART)?, bench.stream(APART)?);
    let (s, o) = (stream.stream, other.stream);
    let (vram, after) = (bench.vram(64)?, bench.word());
    let piece = Piece::made(bench, &kind(bench, CUmemAllocationHandleType::POSIX_FILE_DESCRIPTOR))?;
    let (dropped, heard) = (Seen::leaked(), Seen::leaked());
    bench.store(s, NOWHERE, 1)?;
    calls!(gpu;
        cuLaunchHostFunc(s, Some(host), dropped.data()) => SUCCESS;
        cuStreamAddCallback(s, Some(callback), heard.data(), 0) => SUCCESS;
        cuStreamWriteValue64_v2(s, after.address, 1, 0) => SUCCESS;
        cuStreamQuery(o) => SUCCESS;
    );
    let clock = bench.world().clock();
    let start = clock.now();
    // SAFETY: a live stream.
    let look = || Some(unsafe { gpu.cuStreamQuery(o) }).filter(|code| *code != CUresult::SUCCESS);
    let said = bench.world().spin_poll_by(start + PATIENCE, look);
    let took = clock.now().saturating_since(start);
    require(said == Some(CUresult::ILLEGAL_ADDRESS), || format!("another stream says {said:?} after {took:?}"))?;
    require(took >= SILENT, || format!("the driver noticed after {took:?}"))?;
    let until = clock.now() + PATIENCE;
    let told = bench
        .world()
        .spin_poll_by(until, || (heard.ran.load(Ordering::SeqCst) > 0).then(|| CUresult(heard.status.load(Ordering::SeqCst))));
    require(told == Some(CUresult::ILLEGAL_ADDRESS), || format!("the callback was told {told:?}"))?;
    require(dropped.ran.load(Ordering::SeqCst) == 0, || "the function behind the crash was called".into())?;
    require(after.read() == 0, || "the word behind the crash was written".into())?;

    let (mut n, mut at, mut made, mut free, mut all) = (0, 7, ptr::null_mut(), 0_usize, 0_usize);
    let mut memory_type = 0_u32;
    let mut current = ptr::null_mut();
    let mut host_at: *mut c_void = ptr::dangling_mut();
    let word = 0_u64;
    calls!(gpu;
        cuMemAlloc_v2(&raw mut at, 64) => ILLEGAL_ADDRESS;
        cuMemHostAlloc(&raw mut host_at, 64, 0) => ILLEGAL_ADDRESS;
        cuMemGetInfo_v2(&raw mut free, &raw mut all) => ILLEGAL_ADDRESS;
        cuMemcpyHtoD_v2(vram.at, (&raw const word).cast(), 8) => ILLEGAL_ADDRESS;
        cuMemsetD8Async(vram.at, 0, 64, o) => ILLEGAL_ADDRESS;
        cuStreamCreate(&raw mut made, APART) => ILLEGAL_ADDRESS;
        cuStreamSynchronize(o) => ILLEGAL_ADDRESS;
        cuStreamWriteValue64_v2(o, after.address, 1, 0) => ILLEGAL_ADDRESS;
        cuLaunchHostFunc(o, Some(host), dropped.data()) => ILLEGAL_ADDRESS;
        cuCtxSynchronize() => ILLEGAL_ADDRESS;
        // What asks nothing of the card goes on.
        cuInit(0) => SUCCESS;
        cuDeviceGetCount(&raw mut n) => SUCCESS;
        cuCtxGetCurrent(&raw mut current) => SUCCESS;
        cuPointerGetAttribute((&raw mut memory_type).cast(), devlib_cuda::abi::CUpointer_attribute::MEMORY_TYPE, vram.at) => SUCCESS;
        cuMemUnmap(piece.at, super::memory::GRANULARITY) => SUCCESS;
    );
    require(at == 0 && host_at.is_null(), || format!("a refused allocation is at {at:#x}, and {host_at:p}"))?;
    require(after.read() == 0, || "a refused word was written".into())?;
    let mut again = ptr::null_mut();
    calls!(gpu;
        cuDevicePrimaryCtxReset_v2(bench.device) => SUCCESS;
        cuDevicePrimaryCtxRelease_v2(bench.device) => SUCCESS;
        cuDevicePrimaryCtxRetain(&raw mut again, bench.device) => ILLEGAL_ADDRESS;
    );
    Ok(())
}
