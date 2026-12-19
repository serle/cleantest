//! What a wrong call is answered, each read from the real card; and what a refused one leaves.

use core::{ffi::c_void, ptr};

use cleantest_conformance::{Armed, Stop};
use devlib_cuda::abi::{CUdevice, CUdevice_attribute, CUdeviceptr, CUmemAllocationHandleType, CUmemGenericAllocationHandle, CUpointer_attribute, CUresult, CUstreamBatchMemOpParams};
use devlib_cuda::{cuLaunchKernel, cuMemAlloc_v2};
use worldports::Call as _;

use super::memory::{GRANULARITY, Piece, kind};
use crate::conformance::bench::{APART, Bench, by_number, calls, require, told};

/// More than any card has.
const FAR_TOO_MUCH: usize = 1 << 46;
/// What an out argument holds before a call that must leave it.
const UNTOUCHED: u64 = 0xdead_beef;

pub(super) fn devices<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let mut device = CUdevice(0);
    let mut n = 0;
    let mut address = [0; 4];
    let (mut at, nobody) = (ptr::null_mut(), CUdevice(7));
    calls!(bench.gpu;
        cuInit(1) => INVALID_VALUE;
        cuDeviceGet(&raw mut device, 99) => INVALID_DEVICE;
        cuDeviceGetByPCIBusId(&raw mut device, c"0000:aa:00.0".as_ptr()) => INVALID_DEVICE;
        cuDeviceGetByPCIBusId(&raw mut device, c"nonsense".as_ptr()) => INVALID_VALUE;
        cuDeviceGetPCIBusId(address.as_mut_ptr(), 4, bench.device) => INVALID_VALUE;
        cuDeviceGetAttribute(&raw mut n, CUdevice_attribute(9999), bench.device) => INVALID_VALUE;
        cuDeviceGetAttribute(&raw mut n, CUdevice_attribute(1), nobody) => INVALID_DEVICE;
        cuDeviceCanAccessPeer(&raw mut n, bench.device, bench.device) => SUCCESS;
        cuDevicePrimaryCtxRetain(&raw mut at, nobody) => INVALID_DEVICE;
        cuDevicePrimaryCtxSetFlags_v2(bench.device, 0xff00) => INVALID_VALUE;
        cuCtxCreate_v2(&raw mut at, 0xff00, bench.device) => INVALID_VALUE;
        cuCtxCreate_v2(&raw mut at, 0, nobody) => INVALID_DEVICE;
        cuCtxPushCurrent_v2(ptr::null_mut()) => INVALID_VALUE;
        cuCtxDestroy_v2(ptr::null_mut()) => INVALID_VALUE;
        cuCtxEnablePeerAccess(bench.context, 0) => PEER_ACCESS_UNSUPPORTED;
    );
    require(n == 0 && at.is_null(), || format!("a card reaches itself as a peer: {n}; a refused context is {at:p}"))
}

pub(super) fn memory<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let mut at: CUdeviceptr = UNTOUCHED;
    let mut host: *mut c_void = ptr::dangling_mut();
    let mut flags = 0_u32;
    let vram = bench.vram(4096)?;
    let page = Page::boxed();
    let its = page.address();
    calls!(bench.gpu;
        cuMemAlloc_v2(&raw mut at, FAR_TOO_MUCH) => OUT_OF_MEMORY;
        cuMemAlloc_v2(&raw mut at, 0) => INVALID_VALUE;
        cuMemHostAlloc(&raw mut host, 4096, 0xff00) => INVALID_VALUE;
        cuMemFree_v2(0) => SUCCESS;
        cuMemFree_v2(0x1234) => INVALID_VALUE;
        cuMemFree_v2(vram.at + 64) => INVALID_VALUE;
        cuMemFreeHost(ptr::null_mut()) => SUCCESS;
        cuMemFreeHost(its) => INVALID_VALUE;
        cuMemHostRegister_v2(its, 0, 3) => INVALID_VALUE;
        cuMemHostRegister_v2(ptr::without_provenance_mut(1 << 40), 4096, 3) => INVALID_VALUE;
        cuMemHostUnregister(its) => HOST_MEMORY_NOT_REGISTERED;
        cuMemHostGetFlags(&raw mut flags, its) => INVALID_VALUE;
        cuPointerGetAttribute((&raw mut flags).cast(), CUpointer_attribute::MEMORY_TYPE, 0x1234) => INVALID_VALUE;
    );
    require(at == 0 && host.is_null(), || format!("a refused allocation is at {at:#x}, and on the host at {host:p}"))?;
    at = UNTOUCHED;
    // A card that reaches ordinary memory says so, and answers its address as for any other.
    let mut ordinary = 0;
    // SAFETY: two places of this function's own.
    let got = unsafe { bench.gpu.cuMemHostGetDevicePointer_v2(&raw mut at, its, 0) };
    calls!(bench.gpu; cuDeviceGetAttribute(&raw mut ordinary, CUdevice_attribute::PAGEABLE_MEMORY_ACCESS, bench.device) => SUCCESS;);
    let want = if ordinary == 1 { (CUresult::SUCCESS, its.addr() as u64) } else { (CUresult::INVALID_VALUE, 0) };
    require((got, at) == want, || {
        format!("memory nobody registered is at {at:#x}, {got}, on a card with pageable access {ordinary}")
    })
}

/// Two pages of ordinary memory, on a page's edge.
#[repr(align(4096))]
pub(super) struct Page([core::sync::atomic::AtomicU64; 1024]);

impl Page {
    pub(super) fn boxed() -> Box<Self> {
        Box::new(Self([const { core::sync::atomic::AtomicU64::new(0) }; 1024]))
    }
    pub(super) const fn address(&self) -> *mut c_void {
        self.0.as_ptr().cast_mut().cast()
    }
    pub(super) const fn word(&self, n: usize) -> &core::sync::atomic::AtomicU64 {
        &self.0[n]
    }
}

pub(super) fn pieces<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let shared = kind(bench, CUmemAllocationHandleType::POSIX_FILE_DESCRIPTOR);
    let private = kind(bench, CUmemAllocationHandleType::NONE);
    let (mut handle, mut at): (CUmemGenericAllocationHandle, CUdeviceptr) = (UNTOUCHED, UNTOUCHED);
    let piece = Piece::made(bench, &shared)?;
    let vram = bench.vram(4096)?;
    let mut fd = -5;
    let place = (&raw mut fd).cast();
    let posix = CUmemAllocationHandleType::POSIX_FILE_DESCRIPTOR;
    calls!(bench.gpu;
        cuMemCreate(&raw mut handle, 4096, &raw const shared, 0) => INVALID_VALUE;
        cuMemCreate(&raw mut handle, FAR_TOO_MUCH, &raw const shared, 0) => OUT_OF_MEMORY;
        cuMemAddressReserve(&raw mut at, 4096, 0, 0, 0) => INVALID_VALUE;
        cuMemAddressReserve(&raw mut at, 1 << 60, 0, 0, 0) => OUT_OF_MEMORY;
        cuMemMap(piece.at, GRANULARITY, 0, piece.handle, 0) => INVALID_VALUE;
        cuMemMap(piece.at + 4096, GRANULARITY, 0, piece.handle, 0) => INVALID_VALUE;
        cuMemUnmap(piece.at, GRANULARITY / 2) => INVALID_VALUE;
        cuMemAddressFree(piece.at, GRANULARITY) => INVALID_VALUE;
        cuMemExportToShareableHandle(place, piece.handle, CUmemAllocationHandleType::WIN32, 0) => INVALID_VALUE;
        cuMemRetainAllocationHandle(&raw mut handle, ptr::without_provenance_mut(usize::try_from(vram.at).unwrap_or(0))) => INVALID_VALUE;
        cuMemImportFromShareableHandle(&raw mut handle, by_number(900), posix) => UNKNOWN;
    );
    require((handle, at) == (UNTOUCHED, UNTOUCHED), || format!("refused calls wrote {handle:#x} and {at:#x}"))?;
    let own = Piece::made(bench, &private)?;
    calls!(bench.gpu; cuMemExportToShareableHandle(place, own.handle, posix, 0) => INVALID_VALUE;);
    require(fd == -5 || fd == -1, || format!("a refused export made descriptor {fd}"))
}

pub(super) fn streams<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let stream = bench.stream(APART)?;
    let s = stream.stream;
    let (mut made, mut event, mut odd) = (ptr::null_mut(), ptr::null_mut(), ptr::null_mut());
    let (mut least, mut most) = (9, 9);
    let word = bench.word();
    calls!(bench.gpu;
        cuStreamCreate(&raw mut made, 0xff00) => INVALID_VALUE;
        cuCtxGetStreamPriorityRange(&raw mut least, &raw mut most) => SUCCESS;
        cuEventCreate(&raw mut odd, 0xff00) => INVALID_VALUE;
        cuEventCreate(&raw mut odd, 4) => INVALID_VALUE;
        cuEventCreate(&raw mut event, 0) => SUCCESS;
        cuEventQuery(event) => SUCCESS;
        cuEventQuery(ptr::null_mut()) => INVALID_HANDLE;
        cuStreamWaitEvent(s, event, 9) => INVALID_VALUE;
        cuEventDestroy_v2(event) => SUCCESS;
        cuStreamQuery(ptr::null_mut()) => SUCCESS;
        cuStreamDestroy_v2(ptr::null_mut()) => INVALID_HANDLE;
        cuStreamWriteValue32_v2(s, word.address, 1, 0xff00) => INVALID_VALUE;
        cuStreamWriteValue32_v2(s, word.address + 2, 1, 0) => INVALID_VALUE;
        cuStreamWriteValue32_v2(s, 0x1234, 1, 0) => INVALID_VALUE;
        cuStreamWaitValue32_v2(s, word.address, 0, 0xff00) => INVALID_VALUE;
        cuStreamWaitValue32_v2(s, word.address + 2, 0, 0) => INVALID_VALUE;
        cuLaunchHostFunc(s, None, ptr::null_mut()) => INVALID_VALUE;
        cuStreamAddCallback(s, None, ptr::null_mut(), 0) => INVALID_VALUE;
        cuFlushGPUDirectRDMAWrites(devlib_cuda::abi::CUflushGPUDirectRDMAWritesTarget::CURRENT_CTX, devlib_cuda::abi::CUflushGPUDirectRDMAWritesScope(7)) => INVALID_VALUE;
        cuStreamBatchMemOp_v2(s, 0, ptr::null_mut::<CUstreamBatchMemOpParams>(), 0) => SUCCESS;
    );
    require((least, most) == (0, -5), || format!("priorities {least} to {most}"))?;
    // A priority out of the range is taken, and cut to it.
    calls!(bench.gpu;
        cuStreamCreateWithPriority(&raw mut made, APART, -99) => SUCCESS;
        cuStreamDestroy_v2(made) => SUCCESS;
    );
    Ok(())
}

pub(super) fn modules<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (mut module, mut function) = (ptr::null_mut(), ptr::dangling_mut());
    let stream = bench.stream(APART)?;
    let (s, store) = (stream.stream, bench.store_kernel());
    let word = bench.word();
    let (mut at, mut value) = (word.address, 1_u64);
    let mut arguments: [*mut c_void; 2] = [(&raw mut at).cast(), (&raw mut value).cast()];
    let (a, none) = (arguments.as_mut_ptr(), ptr::null_mut());
    calls!(bench.gpu;
        cuModuleLoadData(&raw mut module, c"garbage, not an image".as_ptr().cast()) => INVALID_IMAGE;
        cuModuleLoadDataEx(&raw mut module, c".version 9.9\n.target sm_99\n".as_ptr().cast(), 0, ptr::null_mut(), ptr::null_mut()) => UNSUPPORTED_PTX_VERSION;
        cuModuleGetFunction(&raw mut function, bench.module(), c"nope".as_ptr()) => NOT_FOUND;
        cuModuleUnload(ptr::null_mut()) => INVALID_HANDLE;
        cuLaunchKernel(store, 0, 1, 1, 1, 1, 1, 0, s, a, none) => INVALID_VALUE;
        cuLaunchKernel(store, 1, 1, 1, 5000, 1, 1, 0, s, a, none) => INVALID_VALUE;
        cuLaunchKernel(store, 1, 1, 1, 1, 1, 1, 1 << 30, s, a, none) => INVALID_VALUE;
        cuLaunchKernel(store, 1, 1, 1, 1, 1, 1, 0, s, ptr::null_mut(), none) => INVALID_VALUE;
        cuLaunchKernel(ptr::null_mut(), 1, 1, 1, 1, 1, 1, 0, s, a, none) => INVALID_HANDLE;
        cuStreamSynchronize(s) => SUCCESS;
    );
    require(module.is_null() && function.is_null(), || format!("a refused module is {module:p}, a function it lacks {function:p}"))?;
    require(word.read() == 0, || "a refused launch ran".into())
}

/// A call the world refuses does not reach the library, and the next one does.
pub(super) fn by_the_world<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let mut at: CUdeviceptr = UNTOUCHED;
    let refused = |entry: &'static str, reason: &'static str, want: CUresult, call: &mut dyn FnMut() -> CUresult| {
        let before = bench.armed.told(entry);
        bench.armed.refuse_next(entry, reason);
        told(entry, call(), want)?;
        let after = bench.armed.told(entry);
        require(after.refused == before.refused + 1 && after.succeeded == before.succeeded, || {
            format!("{entry} was not refused once: {before:?}, then {after:?}")
        })
    };
    // SAFETY: a place of this function's own.
    refused(cuMemAlloc_v2::ENTRY, "OUT_OF_MEMORY", CUresult::OUT_OF_MEMORY, &mut || unsafe {
        bench.gpu.cuMemAlloc_v2(&raw mut at, 64)
    })?;
    let word = bench.word();
    let (mut out, mut value) = (word.address, 1_u64);
    let mut arguments: [*mut c_void; 2] = [(&raw mut out).cast(), (&raw mut value).cast()];
    let stream = bench.stream(APART)?;
    let mut launch = || {
        let (function, a) = (bench.store_kernel(), arguments.as_mut_ptr());
        // SAFETY: the kernel's two arguments, and a word that outlives the stream's work.
        unsafe { bench.gpu.cuLaunchKernel(function, 1, 1, 1, 1, 1, 1, 0, stream.stream, a, ptr::null_mut()) }
    };
    refused(cuLaunchKernel::ENTRY, "LAUNCH_OUT_OF_RESOURCES", CUresult::LAUNCH_OUT_OF_RESOURCES, &mut launch)?;
    calls!(bench.gpu; cuStreamSynchronize(stream.stream) => SUCCESS;);
    require(word.read() == 0, || "the refused launch ran".into())?;
    told("the next launch", launch(), CUresult::SUCCESS)?;
    calls!(bench.gpu; cuStreamSynchronize(stream.stream) => SUCCESS;);
    require(word.read() == 1, || "the next launch did not run".into())
}
