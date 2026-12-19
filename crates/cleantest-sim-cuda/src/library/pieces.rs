//! Memory by the piece: an address range, an allocation, and the mapping of one at the other;
//! and the allocation shared with another process.

use core::ffi::{c_int, c_ulonglong, c_void};
use std::os::fd::{BorrowedFd, IntoRawFd as _};

use cleantest_sim::{
    device::{Card, MapOptions},
    provider::{Provider, fake},
};
use devlib_cuda as cuda;
use devlib_cuda::abi::{
    CUdeviceptr, CUmemAccess_flags, CUmemAccessDesc, CUmemAllocationGranularity_flags, CUmemAllocationHandleType, CUmemAllocationProp, CUmemAllocationType, CUmemGenericAllocationHandle,
    CUmemLocation, CUmemLocationType, CUresult,
};

use super::{INVALID_VALUE, Kind, OK, Refused, devices::card_of, enter, external::retire, gone, handle, no, number, object, put, why};
use crate::{
    gpu::{Gpu, Made},
    model::{GRANULARITY, MAX_RESERVED},
};

/// The card an allocation asked for this way is on: pinned memory of one device.
fn wanted(e: &Provider<'_>, prop: &CUmemAllocationProp) -> Result<Card<Gpu>, Refused> {
    let handles = CUmemAllocationHandleType::POSIX_FILE_DESCRIPTOR.0;
    let fits = prop.r#type == CUmemAllocationType::PINNED && prop.location.r#type == CUmemLocationType::DEVICE && prop.requestedHandleTypes.0 & !handles == 0;
    if !fits {
        return Err(INVALID_VALUE);
    }
    card_of(e, cuda::abi::CUdevice(prop.location.id)).map_err(|_| INVALID_VALUE)
}

#[fake(entry = cuda::cuMemGetAllocationGranularity)]
pub(super) unsafe extern "C" fn cuMemGetAllocationGranularity(
    e: &Provider<'_>,
    granularity: *mut usize,
    prop: *const CUmemAllocationProp,
    option: CUmemAllocationGranularity_flags,
) -> Result<CUresult, Refused> {
    enter(e, "cuMemGetAllocationGranularity")?;
    if prop.is_null() || option.0 > 1 {
        return Err(INVALID_VALUE);
    }
    // SAFETY: the caller's structure.
    wanted(e, &unsafe { prop.read() })?;
    // SAFETY: the caller's place for the number.
    unsafe { put(granularity, GRANULARITY) }
}

/// The world's one card stands for every device here: an address range is of no device.
fn any_card(e: &Provider<'_>) -> Result<Card<Gpu>, Refused> {
    card_of(e, cuda::abi::CUdevice(0))
}

#[fake(entry = cuda::cuMemAddressReserve)]
pub(super) unsafe extern "C" fn cuMemAddressReserve(e: &Provider<'_>, ptr: *mut CUdeviceptr, size: usize, alignment: usize, addr: CUdeviceptr, flags: c_ulonglong) -> Result<CUresult, Refused> {
    enter(e, "cuMemAddressReserve")?;
    let card = any_card(e)?;
    if size == 0 || !size.is_multiple_of(GRANULARITY) || flags != 0 || ptr.is_null() || (alignment != 0 && !alignment.is_power_of_two()) {
        return Err(INVALID_VALUE);
    }
    if size > MAX_RESERVED {
        return Err(no(CUresult::OUT_OF_MEMORY));
    }
    // An address asked for is a hint, which this library never takes.
    let _ = addr;
    // Enough to begin at a multiple of what a mapping is made of.
    let pages = e.memories().map_device_only("cuMemAddressReserve", size + GRANULARITY);
    let at = e.card(card, |gpu, _| gpu.memory.reserve(pages, size));
    // SAFETY: the caller's place for the address.
    unsafe { put(ptr, at) }
}

#[fake(entry = cuda::cuMemAddressFree, on = ptr)]
pub(super) extern "C" fn cuMemAddressFree(e: &Provider<'_>, ptr: CUdeviceptr, size: usize) -> Result<CUresult, Refused> {
    enter(e, "cuMemAddressFree")?;
    let card = any_card(e)?;
    e.card(card, |gpu, _| gpu.memory.unreserve(ptr, size)).map_err(why)?.retire();
    Ok(OK)
}

#[fake(entry = cuda::cuMemCreate)]
pub(super) unsafe extern "C" fn cuMemCreate(e: &Provider<'_>, into: *mut CUmemGenericAllocationHandle, size: usize, prop: *const CUmemAllocationProp, flags: c_ulonglong) -> Result<CUresult, Refused> {
    enter(e, "cuMemCreate")?;
    if into.is_null() || prop.is_null() || flags != 0 || size == 0 || !size.is_multiple_of(GRANULARITY) {
        return Err(INVALID_VALUE);
    }
    // SAFETY: the caller's structure.
    let prop = unsafe { prop.read() };
    let card = wanted(e, &prop)?;
    let (fits, uuid) = e.card(card, |gpu, out| (gpu.memory.has(size, gpu.of_others(out)), gpu.uuid.clone()));
    if !fits {
        return Err(no(CUresult::OUT_OF_MEMORY));
    }
    let memory = e.memories().map_with("cuMemCreate", size, MapOptions::new().device_only().on(uuid));
    let id = number(e, Kind::Allocation, card);
    e.card(card, |gpu, _| gpu.memory.create(id, memory, size, prop)).map_err(why)?;
    // SAFETY: the caller's place for the handle.
    unsafe { put(into, id) }
}

/// The allocation a handle names. A null one is `INVALID_VALUE` here.
fn allocation(e: &Provider<'_>, of: CUmemGenericAllocationHandle, call: &str) -> Result<(u64, Card<Gpu>), Refused> {
    enter(e, call)?;
    if of == 0 {
        return Err(INVALID_VALUE);
    }
    object(e, handle::<c_void>(of), Kind::Allocation, call)
}

/// Lets go of the program's hold; the bytes stay while something is mapped.
#[fake(entry = cuda::cuMemRelease, on = handle)]
pub(super) extern "C" fn cuMemRelease(e: &Provider<'_>, handle: CUmemGenericAllocationHandle) -> Result<CUresult, Refused> {
    let (id, card) = allocation(e, handle, "cuMemRelease")?;
    if let Some(memory) = e.card(card, |gpu, _| gpu.memory.unhold(id)).flatten() {
        retire(e, card, &memory);
        gone(e, id);
    }
    Ok(OK)
}

#[fake(entry = cuda::cuMemMap, on = ptr)]
pub(super) extern "C" fn cuMemMap(e: &Provider<'_>, ptr: CUdeviceptr, size: usize, offset: usize, handle: CUmemGenericAllocationHandle, flags: c_ulonglong) -> Result<CUresult, Refused> {
    let (id, card) = allocation(e, handle, "cuMemMap")?;
    if flags != 0 {
        return Err(INVALID_VALUE);
    }
    e.card(card, |gpu, _| gpu.memory.map(ptr, size, offset, id)).map_err(why)?;
    Ok(OK)
}

/// Unmaps at once, whatever the streams have queued: a kernel that still goes there crashes.
#[fake(entry = cuda::cuMemUnmap, on = ptr)]
pub(super) extern "C" fn cuMemUnmap(e: &Provider<'_>, ptr: CUdeviceptr, size: usize) -> Result<CUresult, Refused> {
    enter(e, "cuMemUnmap")?;
    let card = any_card(e)?;
    let last = e.card(card, |gpu, _| gpu.memory.unmap(ptr, size)).map_err(why)?;
    last.iter().for_each(|memory| retire(e, card, memory));
    Ok(OK)
}

#[fake(entry = cuda::cuMemSetAccess, on = ptr)]
pub(super) unsafe extern "C" fn cuMemSetAccess(e: &Provider<'_>, ptr: CUdeviceptr, size: usize, desc: *const CUmemAccessDesc, count: usize) -> Result<CUresult, Refused> {
    enter(e, "cuMemSetAccess")?;
    if desc.is_null() || count == 0 {
        return Err(INVALID_VALUE);
    }
    for i in 0..count {
        // SAFETY: the caller's `count` structures.
        let asked = unsafe { desc.wrapping_add(i).read() };
        let card = if asked.location.r#type == CUmemLocationType::DEVICE {
            card_of(e, cuda::abi::CUdevice(asked.location.id))
        } else {
            Err(INVALID_VALUE)
        };
        let known = [CUmemAccess_flags::NONE, CUmemAccess_flags::READ, CUmemAccess_flags::READWRITE].contains(&asked.flags);
        if !known {
            return Err(INVALID_VALUE);
        }
        e.card(card.map_err(|_| INVALID_VALUE)?, |gpu, _| gpu.memory.allow(ptr, size, asked.flags)).map_err(why)?;
    }
    Ok(OK)
}

/// Exports an allocation made for it as a descriptor. One that was imported is not exported so
/// again, as the driver refuses it.
#[fake(entry = cuda::cuMemExportToShareableHandle, on = handle)]
pub(super) unsafe extern "C" fn cuMemExportToShareableHandle(
    e: &Provider<'_>,
    shareableHandle: *mut c_void,
    handle: CUmemGenericAllocationHandle,
    handleType: CUmemAllocationHandleType,
    flags: c_ulonglong,
) -> Result<CUresult, Refused> {
    let (id, card) = allocation(e, handle, "cuMemExportToShareableHandle")?;
    if handleType != CUmemAllocationHandleType::POSIX_FILE_DESCRIPTOR || flags != 0 || shareableHandle.is_null() {
        return Err(INVALID_VALUE);
    }
    let memory = e.card(card, |gpu, _| {
        let a = gpu.memory.allocation(id).filter(|a| !a.imported && a.prop.requestedHandleTypes == handleType)?;
        Some(a.memory.clone())
    });
    let fd = e.memories().export_shared(&memory.ok_or(INVALID_VALUE)?).map_err(|_| no(CUresult::OPERATING_SYSTEM))?;
    // SAFETY: the caller's place for the descriptor, which it closes.
    unsafe { put(shareableHandle.cast(), fd.into_raw_fd()) }
}

/// Imports what another process, or this one, exported. The descriptor stays the program's.
#[fake(entry = cuda::cuMemImportFromShareableHandle)]
pub(super) unsafe extern "C" fn cuMemImportFromShareableHandle(
    e: &Provider<'_>,
    handle: *mut CUmemGenericAllocationHandle,
    osHandle: *mut c_void,
    shHandleType: CUmemAllocationHandleType,
) -> Result<CUresult, Refused> {
    enter(e, "cuMemImportFromShareableHandle")?;
    if shHandleType != CUmemAllocationHandleType::POSIX_FILE_DESCRIPTOR || handle.is_null() {
        return Err(INVALID_VALUE);
    }
    let unknown = no(CUresult::UNKNOWN);
    let fd = c_int::try_from(osHandle.addr()).map_err(|_| unknown)?;
    let card = any_card(e)?;
    let uuid = e.card(card, |gpu, _| gpu.uuid.clone());
    if fd < 0 {
        return Err(unknown);
    }
    // SAFETY: not negative; the program keeps it open for the call, and one that is not open is
    // refused by the calls that look at it.
    let fd = unsafe { BorrowedFd::borrow_raw(fd) };
    let memory = e.memories().import_shared("cuMemImport", fd, MapOptions::new().device_only().on(uuid)).map_err(|_| unknown)?;
    let id = number(e, Kind::Allocation, card);
    let prop = CUmemAllocationProp {
        r#type: CUmemAllocationType::PINNED,
        requestedHandleTypes: shHandleType,
        location: CUmemLocation {
            r#type: CUmemLocationType::DEVICE,
            id: 0,
        },
        ..Default::default()
    };
    let is = e.card(card, |gpu, _| gpu.memory.import(id, memory, prop));
    if is != id {
        gone(e, id);
    }
    // SAFETY: the caller's place for the handle.
    unsafe { put(handle, is) }
}

#[fake(entry = cuda::cuMemRetainAllocationHandle, on = addr)]
pub(super) unsafe extern "C" fn cuMemRetainAllocationHandle(e: &Provider<'_>, handle: *mut CUmemGenericAllocationHandle, addr: *mut c_void) -> Result<CUresult, Refused> {
    enter(e, "cuMemRetainAllocationHandle")?;
    let card = any_card(e)?;
    if handle.is_null() {
        return Err(INVALID_VALUE);
    }
    let id = e.card(card, |gpu, _| {
        let Made::Mapped { allocation, .. } = gpu.memory.range(addr.addr() as u64)?.1.made else {
            return None;
        };
        gpu.memory.retain(allocation);
        Some(allocation)
    });
    // SAFETY: the caller's place for the handle.
    unsafe { put(handle, id.ok_or(INVALID_VALUE)?) }
}

#[fake(entry = cuda::cuMemGetAllocationPropertiesFromHandle, on = handle)]
pub(super) unsafe extern "C" fn cuMemGetAllocationPropertiesFromHandle(e: &Provider<'_>, prop: *mut CUmemAllocationProp, handle: CUmemGenericAllocationHandle) -> Result<CUresult, Refused> {
    let (id, card) = allocation(e, handle, "cuMemGetAllocationPropertiesFromHandle")?;
    let is = e.card(card, |gpu, _| gpu.memory.allocation(id).map(|a| Shown(a.prop)));
    // SAFETY: the caller's place for the structure.
    unsafe { put(prop, is.ok_or(INVALID_VALUE)?.0) }
}

/// An allocation's properties on their way out of the card.
struct Shown(CUmemAllocationProp);
