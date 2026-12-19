//! The card's memory, pinned host memory, and what is known of an address.

use core::{
    ffi::{c_uint, c_ulonglong, c_void},
    ptr::NonNull,
};
use std::os::fd::IntoRawFd as _;

use cleantest_sim::{
    device::{Agent, MapOptions, Route},
    provider::{Provider, fake},
};
use devlib_cuda as cuda;
use devlib_cuda::abi::{CUdeviceptr, CUflushGPUDirectRDMAWritesScope, CUflushGPUDirectRDMAWritesTarget, CUmemRangeHandleType, CUpointer_attribute, CUresult};

use super::{Answer, INVALID_VALUE, OK, Refused, context, healthy, no, put, quiet, why, working};
use crate::gpu::{Bytes, Made, Range};

/// Takes a range's bytes from the program: a touch of them from now on is told.
pub(super) fn let_go(range: &Range) {
    match &range.bytes {
        Bytes::Device(memory) => memory.retire(),
        Bytes::Program(memory) => memory.release(),
    }
}

const PORTABLE: u32 = 1;
const DEVICEMAP: u32 = 2;
const WRITECOMBINED: u32 = 4;
const IOMEMORY: u32 = 4;
const READ_ONLY: u32 = 8;

#[fake(entry = cuda::cuMemAlloc_v2, refused = zeroed)]
pub(super) unsafe extern "C" fn cuMemAlloc_v2(e: &Provider<'_>, dptr: *mut CUdeviceptr, bytesize: usize) -> Result<CUresult, Refused> {
    // SAFETY: the caller's place for the address. A call that fails leaves zero there.
    unsafe { put(dptr, 0) }?;
    let (context, card) = working(e, "cuMemAlloc")?;
    if bytesize == 0 {
        return Err(INVALID_VALUE);
    }
    let (fits, uuid) = e.card(card, |gpu, out| (gpu.memory.has(bytesize, gpu.of_others(out)), gpu.uuid.clone()));
    if !fits {
        return Err(no(CUresult::OUT_OF_MEMORY));
    }
    let memory = e.memories().map_with("cuMemAlloc", bytesize, MapOptions::new().device_only().on(uuid));
    let at = e.card(card, |gpu, _| gpu.memory.hold(memory, bytesize, Made::Allocated, context)).map_err(why)?;
    // SAFETY: as above.
    unsafe { put(dptr, at) }
}

/// A refused allocation leaves zero.
unsafe fn zeroed(dptr: *mut CUdeviceptr, _: usize) {
    // SAFETY: the caller's place for the address. A null one is refused before this.
    let _ = unsafe { put(dptr, 0) };
}

/// Frees nothing at all where the address is null, as `free` does.
#[fake(entry = cuda::cuMemFree_v2, on = dptr)]
pub(super) extern "C" fn cuMemFree_v2(e: &Provider<'_>, dptr: CUdeviceptr) -> Result<CUresult, Refused> {
    if dptr == 0 {
        return Ok(OK);
    }
    let (_, card) = working(e, "cuMemFree")?;
    let free = |made| matches!(made, Made::Allocated | Made::External(_));
    let found = e.card(card, |gpu, _| gpu.memory.range(dptr).filter(|(at, r)| *at == dptr && free(r.made)).map(|(_, r)| (r.context, r.made)));
    let (context, made) = found.ok_or(INVALID_VALUE)?;
    quiet(e, card, context, "cuMemFree")?;
    if made != Made::Allocated {
        // A buffer of another library's memory: its addresses go, and the bytes stay.
        e.card(card, |gpu, _| gpu.memory.unmap_import(dptr)).ok_or(INVALID_VALUE)?.retire();
        return Ok(OK);
    }
    let range = e.card(card, |gpu, _| gpu.memory.release(dptr, |made| made == Made::Allocated)).ok_or(INVALID_VALUE)?;
    let_go(&range);
    Ok(OK)
}

#[fake(entry = cuda::cuMemGetInfo_v2)]
pub(super) unsafe extern "C" fn cuMemGetInfo_v2(e: &Provider<'_>, free: *mut usize, total: *mut usize) -> Result<CUresult, Refused> {
    let (_, card) = working(e, "cuMemGetInfo")?;
    let (left, all) = e.card(card, |gpu, out| gpu.memory.free(gpu.of_others(out)));
    for (at, value) in [(free, left), (total, all)] {
        if !at.is_null() {
            // SAFETY: the caller's place for the number.
            unsafe { at.write(usize::try_from(value).unwrap_or(usize::MAX)) };
        }
    }
    Ok(OK)
}

#[fake(entry = cuda::cuMemHostAlloc, refused = no_pages)]
pub(super) unsafe extern "C" fn cuMemHostAlloc(e: &Provider<'_>, pp: *mut *mut c_void, bytesize: usize, Flags: c_uint) -> Result<CUresult, Refused> {
    /// More than any host pins.
    const MOST: usize = 1 << 40;
    // SAFETY: the caller's place for the address. A call that fails leaves null there.
    unsafe { put(pp, core::ptr::null_mut()) }?;
    let (context, card) = working(e, "cuMemHostAlloc")?;
    if bytesize == 0 || Flags & !(PORTABLE | DEVICEMAP | WRITECOMBINED) != 0 {
        return Err(INVALID_VALUE);
    }
    if bytesize >= MOST {
        return Err(no(CUresult::OUT_OF_MEMORY));
    }
    let how = if Flags & WRITECOMBINED == 0 { MapOptions::new() } else { MapOptions::new().write_combined() };
    let memory = e.memories().map_with("cuMemHostAlloc", bytesize, how);
    let pages = memory.address().as_ptr();
    // The driver maps it for the device whether it is asked to or not.
    let made = Made::Host(Flags | DEVICEMAP);
    e.card(card, |gpu, _| gpu.memory.hold(memory, bytesize, made, context)).map_err(why)?;
    // SAFETY: as above.
    unsafe { put(pp, pages.cast()) }
}

/// A refused allocation leaves null.
unsafe fn no_pages(pp: *mut *mut c_void, _: usize, _: c_uint) {
    // SAFETY: the caller's place for the address. A null one is refused before this.
    let _ = unsafe { put(pp, core::ptr::null_mut()) };
}

fn address(p: *mut c_void) -> CUdeviceptr {
    p.addr() as u64
}

#[fake(entry = cuda::cuMemFreeHost, on = p)]
pub(super) extern "C" fn cuMemFreeHost(e: &Provider<'_>, p: *mut c_void) -> Result<CUresult, Refused> {
    if p.is_null() {
        return Ok(OK);
    }
    unpin(e, p, |made| matches!(made, Made::Host(_)), INVALID_VALUE, "cuMemFreeHost")
}

fn unpin(e: &Provider<'_>, p: *mut c_void, is: fn(Made) -> bool, absent: Refused, call: &str) -> Answer {
    let (_, card) = working(e, call)?;
    let at = address(p);
    let found = e.card(card, |gpu, _| gpu.memory.range(at).filter(|(start, r)| *start == at && is(r.made)).map(|(_, r)| r.context));
    let context = found.ok_or(absent)?;
    quiet(e, card, context, call)?;
    let range = e.card(card, |gpu, _| gpu.memory.release(at, is)).ok_or(absent)?;
    let_go(&range);
    Ok(OK)
}

/// Pins the program's `[p, p + bytesize)`, which the card then reads and writes.
#[fake(entry = cuda::cuMemHostRegister_v2, on = p)]
pub(super) unsafe extern "C" fn cuMemHostRegister_v2(e: &Provider<'_>, p: *mut c_void, bytesize: usize, Flags: c_uint) -> Result<CUresult, Refused> {
    let (context, card) = working(e, "cuMemHostRegister")?;
    let start = NonNull::new(p.cast::<u8>()).ok_or(INVALID_VALUE)?;
    if bytesize == 0 || Flags & !(PORTABLE | DEVICEMAP | IOMEMORY | READ_ONLY) != 0 {
        return Err(INVALID_VALUE);
    }
    if e.card(card, |gpu, _| gpu.memory.overlaps(address(p), bytesize)) {
        return Err(no(CUresult::HOST_MEMORY_ALREADY_REGISTERED));
    }
    if !mapped(address(p), bytesize, Flags & READ_ONLY == 0) {
        return Err(INVALID_VALUE);
    }
    // SAFETY: the caller's promise to `cuMemHostRegister`: the range is its own, and valid until
    // it is unregistered.
    let memory = unsafe { e.memories().register_memory("cuMemHostRegister", start, bytesize) };
    e.card(card, |gpu, _| gpu.memory.register(memory, Flags | DEVICEMAP, context));
    Ok(OK)
}

/// Whether the process has memory at all of `[at, at + len)`, which it may write where `written`.
fn mapped(at: u64, len: usize, written: bool) -> bool {
    let Ok(maps) = std::fs::read_to_string("/proc/self/maps") else { return true };
    let end = at.saturating_add(len as u64);
    let mut reached = at;
    for line in maps.lines() {
        let Some((range, rest)) = line.split_once(' ') else { continue };
        let Some((from, to)) = range.split_once('-') else { continue };
        let (Ok(from), Ok(to)) = (u64::from_str_radix(from, 16), u64::from_str_radix(to, 16)) else {
            continue;
        };
        if from <= reached && reached < to && (!written || rest.as_bytes().get(1) == Some(&b'w')) {
            reached = to;
        }
    }
    reached >= end
}

#[fake(entry = cuda::cuMemHostUnregister, on = p)]
pub(super) extern "C" fn cuMemHostUnregister(e: &Provider<'_>, p: *mut c_void) -> Result<CUresult, Refused> {
    let absent = no(CUresult::HOST_MEMORY_NOT_REGISTERED);
    unpin(e, p, |made| matches!(made, Made::Registered(_)), absent, "cuMemHostUnregister")
}

/// The flags of the pinned range `p` is in.
fn pinned(e: &Provider<'_>, p: *mut c_void, call: &str) -> Result<u32, Refused> {
    let (_, card) = working(e, call)?;
    let made = e.card(card, |gpu, _| gpu.memory.range(address(p)).map(|(_, r)| r.made));
    match made {
        Some(Made::Host(flags) | Made::Registered(flags)) => Ok(flags),
        _ => Err(INVALID_VALUE),
    }
}

#[fake(entry = cuda::cuMemHostGetFlags, on = p)]
pub(super) unsafe extern "C" fn cuMemHostGetFlags(e: &Provider<'_>, pFlags: *mut c_uint, p: *mut c_void) -> Result<CUresult, Refused> {
    let flags = pinned(e, p, "cuMemHostGetFlags")?;
    // SAFETY: the caller's place for the flags.
    unsafe { put(pFlags, flags) }
}

/// The card reaches pinned memory at the program's own address.
#[fake(entry = cuda::cuMemHostGetDevicePointer_v2, on = p)]
pub(super) unsafe extern "C" fn cuMemHostGetDevicePointer_v2(e: &Provider<'_>, pdptr: *mut CUdeviceptr, p: *mut c_void, Flags: c_uint) -> Result<CUresult, Refused> {
    // SAFETY: the caller's place for the address. A call that fails leaves zero there.
    unsafe { put(pdptr, 0) }?;
    pinned(e, p, "cuMemHostGetDevicePointer")?;
    if Flags != 0 {
        return Err(INVALID_VALUE);
    }
    // SAFETY: as above.
    unsafe { put(pdptr, address(p)) }
}

#[fake(entry = cuda::cuPointerGetAttribute, on = ptr)]
pub(super) unsafe extern "C" fn cuPointerGetAttribute(e: &Provider<'_>, data: *mut c_void, attribute: CUpointer_attribute, ptr: CUdeviceptr) -> Result<CUresult, Refused> {
    /// `CU_MEMORYTYPE_HOST` and `CU_MEMORYTYPE_DEVICE`.
    const TYPES: [u32; 2] = [1, 2];
    let (_, card) = context(e, "cuPointerGetAttribute")?;
    let found = e.card(card, |gpu, _| gpu.memory.range(ptr).map(|(start, r)| (start, r.len, r.made, r.context)));
    let (start, len, made, context) = found.ok_or(INVALID_VALUE)?;
    let host = matches!(made, Made::Host(_) | Made::Registered(_));
    // An attribute is a number of 32 bits, or of 64 for an address, a size or a handle.
    let (narrow, wide) = match attribute {
        CUpointer_attribute::MEMORY_TYPE => (Some(TYPES[usize::from(!host)]), 0),
        CUpointer_attribute::IS_MANAGED => (Some(0), 0),
        CUpointer_attribute::DEVICE_ORDINAL => (Some(super::devices::device_of(e, card).0.cast_unsigned()), 0),
        CUpointer_attribute::CONTEXT => (None, context),
        CUpointer_attribute::DEVICE_POINTER => (None, ptr),
        CUpointer_attribute::HOST_POINTER if host => (None, ptr),
        CUpointer_attribute::RANGE_START_ADDR => (None, start),
        CUpointer_attribute::RANGE_SIZE => (None, len as u64),
        CUpointer_attribute::HOST_POINTER => return Err(INVALID_VALUE),
        other => {
            e.fail(format!("cuPointerGetAttribute: the simulated library does not answer attribute {}", other.0));
            return Err(INVALID_VALUE);
        }
    };
    match narrow {
        // SAFETY: the caller's place for a number of 32 bits, which this attribute is.
        Some(value) => unsafe { put(data.cast(), value) },
        // SAFETY: the caller's place for one of 64, which this attribute is.
        None => unsafe { put(data.cast(), wide) },
    }
}

/// Exports a range as a dma-buf, which a network card registers.
#[fake(entry = cuda::cuMemGetHandleForAddressRange, on = dptr)]
pub(super) unsafe extern "C" fn cuMemGetHandleForAddressRange(
    e: &Provider<'_>,
    into: *mut c_void,
    dptr: CUdeviceptr,
    size: usize,
    handleType: CUmemRangeHandleType,
    flags: c_ulonglong,
) -> Result<CUresult, Refused> {
    let (_, card) = working(e, "cuMemGetHandleForAddressRange")?;
    if handleType != CUmemRangeHandleType::DMA_BUF_FD || flags != 0 || size == 0 {
        return Err(INVALID_VALUE);
    }
    let found = e.card(card, |gpu, _| gpu.memory.range(dptr).map(|(start, r)| (start, r.clone())));
    let (start, range) = found.ok_or(INVALID_VALUE)?;
    let Bytes::Device(memory) = &range.bytes else { return Err(INVALID_VALUE) };
    // What another library made leaves by that library alone.
    if matches!(range.made, Made::External(_)) {
        return Err(INVALID_VALUE);
    }
    if dptr != start || size < range.len || matches!(range.made, Made::Host(_)) {
        e.fail("cuMemGetHandleForAddressRange: the simulated library exports an allocation whole, from its first byte");
        return Err(no(CUresult::NOT_SUPPORTED));
    }
    let buffer = e.memories().export_dma_buf(memory, "nv_dmabuf", Route::Bar).map_err(|_| no(CUresult::OPERATING_SYSTEM))?;
    // SAFETY: the caller's place for the descriptor, which it closes.
    unsafe { put(into.cast(), buffer.into_raw_fd()) }
}

/// Makes what a network card wrote visible to the card's kernels.
#[fake(entry = cuda::cuFlushGPUDirectRDMAWrites)]
pub(super) extern "C" fn cuFlushGPUDirectRDMAWrites(e: &Provider<'_>, target: CUflushGPUDirectRDMAWritesTarget, scope: CUflushGPUDirectRDMAWritesScope) -> Result<CUresult, Refused> {
    type To = CUflushGPUDirectRDMAWritesScope;
    let (_, card) = context(e, "cuFlushGPUDirectRDMAWrites")?;
    healthy(e)?;
    if target != CUflushGPUDirectRDMAWritesTarget::CURRENT_CTX || ![To::OWNER, To::ALL_DEVICES].contains(&scope) {
        return Err(INVALID_VALUE);
    }
    let uuid = e.card(card, |gpu, _| gpu.uuid.clone());
    e.memories().begin_flush(Some(&uuid), Agent::Card, Agent::Gpu).end();
    Ok(OK)
}
