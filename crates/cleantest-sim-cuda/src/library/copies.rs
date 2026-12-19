//! Copies and fills, on a stream or at once.

use core::{
    ffi::{c_uchar, c_void},
    slice,
};

use cleantest_sim::{
    device::Card,
    provider::{Provider, fake},
};
use devlib_cuda as cuda;
use devlib_cuda::abi::{CUdeviceptr, CUresult, CUstream};

use super::{
    Answer, INVALID_VALUE, OK, Refused,
    streams::{finished, stream, submit},
    working,
};
use crate::gpu::{Gpu, HostPlace, Op, Place};

fn reaches(e: &Provider<'_>, card: Card<Gpu>, at: CUdeviceptr, len: usize) -> Result<(), Refused> {
    if e.card(card, |gpu, _| gpu.memory.reaches(at, len)) { Ok(()) } else { Err(INVALID_VALUE) }
}

/// Where a copy reads the host's `at`: pinned memory when the stream gets there, and ordinary
/// memory now.
///
/// # Safety
///
/// `at` is valid for reads of `len` bytes.
unsafe fn source(e: &Provider<'_>, card: Card<Gpu>, at: *const c_void, len: usize) -> Result<Place, Refused> {
    if at.is_null() {
        return Err(INVALID_VALUE);
    }
    let address = at.addr() as u64;
    if e.card(card, |gpu, _| gpu.memory.is_pinned(address, len)) {
        return Ok(Place::Device(address));
    }
    // SAFETY: the caller's.
    Ok(Place::Read(unsafe { slice::from_raw_parts(at.cast::<u8>(), len) }.into()))
}

/// Copies `len` bytes on `on`, and waits for it where the memory is not the library's to write
/// later, or the call is one that waits.
fn copy(e: &Provider<'_>, on: CUstream, (to, from, len): (Place, Place, usize), waits: bool, call: &str) -> Answer {
    let waits = waits || matches!(to, Place::Host(_));
    let (card, id, given) = submit(e, on, call, Op::Copy { to, from, len })?;
    if waits {
        finished(e, card, id, given, call)?;
    }
    Ok(OK)
}

/// # Safety
///
/// `srcHost` is valid for reads of `len` bytes, until the stream has read them if it is pinned.
unsafe fn upload(e: &Provider<'_>, on: CUstream, at: CUdeviceptr, from: *const c_void, len: usize, waits: bool, call: &str) -> Answer {
    let (_, card) = working(e, call)?;
    if len == 0 {
        return Ok(OK);
    }
    reaches(e, card, at, len)?;
    // SAFETY: the caller's.
    let from = unsafe { source(e, card, from, len) }?;
    copy(e, on, (Place::Device(at), from, len), waits, call)
}

/// # Safety
///
/// `into` is valid for writes of `len` bytes, until the stream has written them if it is pinned.
unsafe fn download(e: &Provider<'_>, on: CUstream, into: *mut c_void, at: CUdeviceptr, len: usize, waits: bool, call: &str) -> Answer {
    let (_, card) = working(e, call)?;
    if len == 0 {
        return Ok(OK);
    }
    reaches(e, card, at, len)?;
    if into.is_null() {
        return Err(INVALID_VALUE);
    }
    let address = into.addr() as u64;
    let pinned = e.card(card, |gpu, _| gpu.memory.is_pinned(address, len));
    let to = if pinned {
        Place::Device(address)
    } else {
        // SAFETY: the caller's; the call waits for a copy to memory that is not pinned.
        Place::Host(unsafe { HostPlace::new(into.cast()) })
    };
    copy(e, on, (to, Place::Device(at), len), waits, call)
}

const NONE: CUstream = core::ptr::null_mut();

#[fake(entry = cuda::cuMemcpyHtoD_v2, on = dstDevice)]
pub(super) unsafe extern "C" fn cuMemcpyHtoD_v2(e: &Provider<'_>, dstDevice: CUdeviceptr, srcHost: *const c_void, ByteCount: usize) -> Result<CUresult, Refused> {
    // SAFETY: the caller's promise, whole.
    unsafe { upload(e, NONE, dstDevice, srcHost, ByteCount, true, "cuMemcpyHtoD") }
}

#[fake(entry = cuda::cuMemcpyHtoDAsync_v2, on = hStream)]
pub(super) unsafe extern "C" fn cuMemcpyHtoDAsync_v2(e: &Provider<'_>, dstDevice: CUdeviceptr, srcHost: *const c_void, ByteCount: usize, hStream: CUstream) -> Result<CUresult, Refused> {
    // SAFETY: the caller's promise, whole.
    unsafe { upload(e, hStream, dstDevice, srcHost, ByteCount, false, "cuMemcpyHtoDAsync") }
}

#[fake(entry = cuda::cuMemcpyDtoH_v2, on = srcDevice)]
pub(super) unsafe extern "C" fn cuMemcpyDtoH_v2(e: &Provider<'_>, dstHost: *mut c_void, srcDevice: CUdeviceptr, ByteCount: usize) -> Result<CUresult, Refused> {
    // SAFETY: the caller's promise, whole.
    unsafe { download(e, NONE, dstHost, srcDevice, ByteCount, true, "cuMemcpyDtoH") }
}

#[fake(entry = cuda::cuMemcpyDtoHAsync_v2, on = hStream)]
pub(super) unsafe extern "C" fn cuMemcpyDtoHAsync_v2(e: &Provider<'_>, dstHost: *mut c_void, srcDevice: CUdeviceptr, ByteCount: usize, hStream: CUstream) -> Result<CUresult, Refused> {
    // SAFETY: the caller's promise, whole.
    unsafe { download(e, hStream, dstHost, srcDevice, ByteCount, false, "cuMemcpyDtoHAsync") }
}

/// Returns at once, as the driver does for two addresses of one card: the copy is the context's
/// own stream's.
#[fake(entry = cuda::cuMemcpyDtoD_v2, on = dstDevice)]
pub(super) extern "C" fn cuMemcpyDtoD_v2(e: &Provider<'_>, dstDevice: CUdeviceptr, srcDevice: CUdeviceptr, ByteCount: usize) -> Result<CUresult, Refused> {
    let (_, card) = working(e, "cuMemcpyDtoD")?;
    if ByteCount == 0 {
        return Ok(OK);
    }
    reaches(e, card, dstDevice, ByteCount)?;
    reaches(e, card, srcDevice, ByteCount)?;
    let places = (Place::Device(dstDevice), Place::Device(srcDevice), ByteCount);
    copy(e, NONE, places, false, "cuMemcpyDtoD")
}

/// Copies between any two addresses: an address the card does not reach is the host's.
#[fake(entry = cuda::cuMemcpyAsync, on = hStream)]
pub(super) unsafe extern "C" fn cuMemcpyAsync(e: &Provider<'_>, dst: CUdeviceptr, src: CUdeviceptr, ByteCount: usize, hStream: CUstream) -> Result<CUresult, Refused> {
    let (_, card) = working(e, "cuMemcpyAsync")?;
    if ByteCount == 0 {
        return Ok(OK);
    }
    let of = |at| e.card(card, |gpu, _| gpu.memory.reaches(at, ByteCount));
    let host = |at: CUdeviceptr| core::ptr::with_exposed_provenance_mut::<u8>(usize::try_from(at).unwrap_or(usize::MAX));
    if dst == 0 || src == 0 {
        return Err(INVALID_VALUE);
    }
    let from = if of(src) {
        Place::Device(src)
    } else {
        // SAFETY: the caller's promise: not the card's, so its own memory.
        unsafe { source(e, card, host(src).cast(), ByteCount) }?
    };
    let to = if of(dst) {
        Place::Device(dst)
    } else {
        // SAFETY: the caller's promise, as above; the call waits for such a copy.
        Place::Host(unsafe { HostPlace::new(host(dst)) })
    };
    copy(e, hStream, (to, from, ByteCount), false, "cuMemcpyAsync")
}

#[fake(entry = cuda::cuMemsetD8Async, on = hStream)]
pub(super) extern "C" fn cuMemsetD8Async(e: &Provider<'_>, dstDevice: CUdeviceptr, uc: c_uchar, N: usize, hStream: CUstream) -> Result<CUresult, Refused> {
    let (card, _) = stream(e, hStream, "cuMemsetD8Async")?;
    if N == 0 {
        return Ok(OK);
    }
    reaches(e, card, dstDevice, N)?;
    submit(e, hStream, "cuMemsetD8Async", Op::Fill { at: dstDevice, len: N, byte: uc })?;
    Ok(CUresult::SUCCESS)
}
