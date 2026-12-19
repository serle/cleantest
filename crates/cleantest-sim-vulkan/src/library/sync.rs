//! Semaphores and fences, waited for, signalled and shared from the host.

use core::ffi::c_int;
use std::os::fd::{BorrowedFd, FromRawFd as _, IntoRawFd as _, OwnedFd};

use cleantest_sim::provider::{Provider, fake};
use devlib_vulkan as vk;
use devlib_vulkan::abi::{
    VkAllocationCallbacks, VkBool32, VkDevice, VkExportFenceCreateInfo, VkExportSemaphoreCreateInfo, VkExternalFenceHandleTypeFlags, VkExternalSemaphoreHandleTypeFlags, VkFence, VkFenceCreateFlags,
    VkFenceCreateInfo, VkFenceGetFdInfoKHR, VkImportSemaphoreFdInfoKHR, VkResult, VkSemaphore, VkSemaphoreCreateInfo, VkSemaphoreGetFdInfoKHR, VkSemaphoreImportFlags, VkSemaphoreSignalInfo,
    VkSemaphoreType, VkSemaphoreTypeCreateInfo, VkSemaphoreWaitFlags, VkSemaphoreWaitInfo, VkStructureType,
};

use super::{OK, Patience, Refused, UNKNOWN, extended, handle, healthy, id, memory::spend, no, number, on_device, put, until, working};
use crate::{
    chain::{Chain, array, structure},
    gpu::{Binary, Counts, Fence, Semaphore, misuse},
    model::{FENCE_FD, SEMAPHORE_FD},
};

#[fake(entry = vk::vkCreateSemaphore, on = device)]
pub(super) unsafe extern "C" fn vkCreateSemaphore(
    e: &Provider<'_>,
    device: VkDevice,
    pCreateInfo: *const VkSemaphoreCreateInfo,
    _pAllocator: *const VkAllocationCallbacks,
    pSemaphore: *mut VkSemaphore,
) -> Result<VkResult, Refused> {
    use VkStructureType as Is;
    let call = "vkCreateSemaphore";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    // SAFETY: the caller's structure.
    let info = unsafe { structure(e, call, pCreateInfo, Is::SEMAPHORE_CREATE_INFO) }.ok_or(UNKNOWN)?;
    // SAFETY: its chain.
    let chain = unsafe { Chain::read(e, call, info.pNext, &[Is::SEMAPHORE_TYPE_CREATE_INFO, Is::EXPORT_SEMAPHORE_CREATE_INFO]) };
    let (kind, first) = chain
        .find(Is::SEMAPHORE_TYPE_CREATE_INFO)
        // SAFETY: found in the caller's chain as this type.
        .map(|at| unsafe { at.cast::<VkSemaphoreTypeCreateInfo>().read() })
        .map_or((VkSemaphoreType::BINARY, 0), |t| (t.semaphoreType, t.initialValue));
    let exports = chain
        .find(Is::EXPORT_SEMAPHORE_CREATE_INFO)
        // SAFETY: as above.
        .map_or(0, |at| unsafe { at.cast::<VkExportSemaphoreCreateInfo>().read() }.handleTypes.0);
    let counts = if kind == VkSemaphoreType::TIMELINE { Counts::Timeline } else { Counts::Binary };
    e.card(card, |gpu, out| {
        if counts == Counts::Timeline && !gpu.device(owner).is_some_and(|d| d.timelines) {
            let why = format!("{call}: the device was made without timelineSemaphore");
            misuse(out, "VkSemaphoreTypeCreateInfo-timelineSemaphore-03252", why);
        }
        if counts == Counts::Binary && first != 0 {
            misuse(out, "VkSemaphoreTypeCreateInfo-semaphoreType-03279", format!("{call}: a binary semaphore was to begin at {first}"));
        }
    });
    let word = e.memories().new_semaphore("VkSemaphore", counts.shared());
    if counts == Counts::Timeline && first > 0 && !word.signal(first) {
        return Err(UNKNOWN);
    }
    let semaphore = Semaphore {
        device: owner,
        counts,
        exports,
        word,
        binary: Binary::default(),
    };
    let id = number(e);
    e.card(card, |gpu, _| gpu.semaphores.insert(id, semaphore));
    // SAFETY: the caller's place for the handle.
    unsafe { put(pSemaphore, handle(id)) }
}

#[fake(entry = vk::vkDestroySemaphore, on = semaphore)]
pub(super) extern "C" fn vkDestroySemaphore(e: &Provider<'_>, device: VkDevice, semaphore: VkSemaphore, _pAllocator: *const VkAllocationCallbacks) {
    if let Some((owner, card)) = on_device(e, device, "vkDestroySemaphore")
        && !semaphore.is_null()
    {
        e.card(card, |gpu, out| gpu.destroy_semaphore(owner, id(semaphore), out));
    }
}

#[fake(entry = vk::vkGetSemaphoreFdKHR, on = device)]
pub(super) unsafe extern "C" fn vkGetSemaphoreFdKHR(e: &Provider<'_>, device: VkDevice, pGetFdInfo: *const VkSemaphoreGetFdInfoKHR, pFd: *mut c_int) -> Result<VkResult, Refused> {
    let call = "vkGetSemaphoreFdKHR";
    let full = no(VkResult::ERROR_TOO_MANY_OBJECTS);
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    extended(e, owner, SEMAPHORE_FD, call)?;
    // SAFETY: the caller's structure.
    let asked = unsafe { structure(e, call, pGetFdInfo, VkStructureType::SEMAPHORE_GET_FD_INFO_KHR) }.ok_or(UNKNOWN)?;
    let as_file = asked.handleType == VkExternalSemaphoreHandleTypeFlags::SYNC_FD_BIT;
    let word = e.card(card, |gpu, out| {
        let s = gpu.get::<Semaphore>(owner, id(asked.semaphore), call, out)?;
        if s.exports & asked.handleType.0 == 0 {
            let why = format!("{call}: semaphore {:p} was not made to be exported as {:#x}", asked.semaphore, asked.handleType.0);
            misuse(out, "VkSemaphoreGetFdInfoKHR-handleType-01132", why);
            return None;
        }
        s.binary.shared |= !as_file;
        Some(s.word.clone())
    });
    let word = word.ok_or(UNKNOWN)?;
    let fd = if as_file {
        let (file, fd) = e.memories().new_sync_file("vulkan").map_err(|_| full)?;
        e.card(card, |gpu, out| gpu.semaphore_to_file(owner, id(asked.semaphore), &file, out));
        fd
    } else {
        e.memories().export_semaphore(&word).map_err(|_| full)?
    };
    if pFd.is_null() {
        return Err(UNKNOWN);
    }
    // SAFETY: the caller's place for the descriptor, which it closes.
    unsafe { put(pFd, fd.into_raw_fd()) }
}

#[fake(entry = vk::vkImportSemaphoreFdKHR, on = device)]
pub(super) unsafe extern "C" fn vkImportSemaphoreFdKHR(e: &Provider<'_>, device: VkDevice, pImportSemaphoreFdInfo: *const VkImportSemaphoreFdInfoKHR) -> Result<VkResult, Refused> {
    let call = "vkImportSemaphoreFdKHR";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    extended(e, owner, SEMAPHORE_FD, call)?;
    let is = VkStructureType::IMPORT_SEMAPHORE_FD_INFO_KHR;
    // SAFETY: the caller's structure.
    let asked = unsafe { structure(e, call, pImportSemaphoreFdInfo, is) }.ok_or(UNKNOWN)?;
    let into = id(asked.semaphore);
    let temporary = asked.flags.contains(VkSemaphoreImportFlags::TEMPORARY_BIT);
    let as_file = asked.handleType == VkExternalSemaphoreHandleTypeFlags::SYNC_FD_BIT;
    let counts = e.card(card, |gpu, out| {
        let busy = gpu.is_busy(into);
        let counts = gpu.get::<Semaphore>(owner, into, call, out)?.counts;
        if busy {
            misuse(out, "vkImportSemaphoreFdKHR-semaphore-01142", format!("{call}: a batch that names semaphore {into:#x} has not ended"));
        }
        if as_file && !temporary {
            let why = format!("{call}: a sync file is imported for one wait, and TEMPORARY was not given");
            misuse(out, "VkImportSemaphoreFdInfoKHR-handleType-07307", why);
            return None;
        }
        Some(counts)
    });
    let counts = counts.ok_or(UNKNOWN)?;
    if !as_file && temporary {
        e.fail(format!("{call}: the simulated driver imports an opaque descriptor for good, and not for one wait"));
        return Err(UNKNOWN);
    }
    if as_file && asked.fd == -1 {
        e.card(card, |gpu, _| gpu.import_file(into, None));
        return Ok(OK);
    }
    if asked.fd < 0 {
        return Err(no(VkResult::ERROR_INVALID_EXTERNAL_HANDLE));
    }
    // SAFETY: not negative; the program gives an open descriptor for the call.
    let lent = unsafe { BorrowedFd::borrow_raw(asked.fd) };
    if as_file {
        let file = e.memories().sync_file(lent).ok_or(no(VkResult::ERROR_INVALID_EXTERNAL_HANDLE))?;
        e.card(card, |gpu, _| gpu.import_file(into, Some(file)));
    } else {
        let word = e.memories().import_semaphore("vkImportSemaphoreFdKHR", lent);
        let word = word.map_err(|_| {
            spend(e, false);
            no(VkResult::ERROR_INITIALIZATION_FAILED)
        })?;
        if word.kind() != counts.shared() {
            e.card(card, |_, out| {
                let why = format!("{call}: the descriptor is of a semaphore of the other type");
                misuse(out, "VkImportSemaphoreFdInfoKHR-handleType-03264", why);
            });
            return Err(no(VkResult::ERROR_INITIALIZATION_FAILED));
        }
        e.card(card, |gpu, _| gpu.import_word(into, word));
    }
    // SAFETY: a successful import takes the number over from the program, which gave it.
    drop(unsafe { OwnedFd::from_raw_fd(asked.fd) });
    Ok(OK)
}

#[fake(entry = vk::vkSignalSemaphore, on = device)]
pub(super) unsafe extern "C" fn vkSignalSemaphore(e: &Provider<'_>, device: VkDevice, pSignalInfo: *const VkSemaphoreSignalInfo) -> Result<VkResult, Refused> {
    let call = "vkSignalSemaphore";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    // SAFETY: the caller's structure.
    let asked = unsafe { structure(e, call, pSignalInfo, VkStructureType::SEMAPHORE_SIGNAL_INFO) }.ok_or(UNKNOWN)?;
    e.card(card, |gpu, out| gpu.signal_from_host(owner, id(asked.semaphore), asked.value, out));
    Ok(OK)
}

#[fake(entry = vk::vkWaitSemaphores, on = device)]
pub(super) unsafe extern "C" fn vkWaitSemaphores(e: &Provider<'_>, device: VkDevice, pWaitInfo: *const VkSemaphoreWaitInfo, timeout: u64) -> Result<VkResult, Refused> {
    let call = "vkWaitSemaphores";
    let (owner, card) = working(e, device, call)?;
    // SAFETY: the caller's structure.
    let asked = unsafe { structure(e, call, pWaitInfo, VkStructureType::SEMAPHORE_WAIT_INFO) }.ok_or(UNKNOWN)?;
    // SAFETY: the array of handles the structure gives.
    let semaphores = unsafe { array(asked.pSemaphores, asked.semaphoreCount) };
    // SAFETY: the array of values it gives.
    let values = unsafe { array(asked.pValues, asked.semaphoreCount) };
    let any = asked.flags.contains(VkSemaphoreWaitFlags::ANY_BIT);
    let mut waits = Vec::new();
    for (semaphore, value) in semaphores.into_iter().zip(values) {
        let word = e.card(card, |gpu, out| {
            let s = gpu.get::<Semaphore>(owner, id(semaphore), call, out)?;
            if s.counts == Counts::Binary {
                let why = format!("{call}: semaphore {semaphore:p} is a binary one");
                misuse(out, "VkSemaphoreWaitInfo-pSemaphores-03256", why);
                return None;
            }
            Some(s.word.clone())
        });
        waits.push((word.ok_or(UNKNOWN)?, value));
    }
    until(e, (owner, card), call, Patience::of(timeout), |_, _| {
        let mut reached = waits.iter().map(|(word, value)| word.value() >= *value);
        if any { reached.any(|r| r) } else { reached.all(|r| r) }
    })
}

#[fake(entry = vk::vkGetSemaphoreCounterValue, on = semaphore)]
pub(super) unsafe extern "C" fn vkGetSemaphoreCounterValue(e: &Provider<'_>, device: VkDevice, semaphore: VkSemaphore, pValue: *mut u64) -> Result<VkResult, Refused> {
    let call = "vkGetSemaphoreCounterValue";
    let (owner, card) = working(e, device, call)?;
    let value = e.card(card, |gpu, out| {
        let s = gpu.get::<Semaphore>(owner, id(semaphore), call, out)?;
        if s.counts == Counts::Binary {
            let why = format!("{call}: semaphore {semaphore:p} is a binary one");
            misuse(out, "vkGetSemaphoreCounterValue-semaphore-03255", why);
        }
        Some(s.word.value())
    });
    // SAFETY: the caller's place for the value.
    unsafe { put(pValue, value.ok_or(UNKNOWN)?) }
}

#[fake(entry = vk::vkCreateFence, on = device)]
pub(super) unsafe extern "C" fn vkCreateFence(
    e: &Provider<'_>,
    device: VkDevice,
    pCreateInfo: *const VkFenceCreateInfo,
    _pAllocator: *const VkAllocationCallbacks,
    pFence: *mut VkFence,
) -> Result<VkResult, Refused> {
    use VkStructureType as Is;
    let call = "vkCreateFence";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    // SAFETY: the caller's structure.
    let info = unsafe { structure(e, call, pCreateInfo, Is::FENCE_CREATE_INFO) }.ok_or(UNKNOWN)?;
    // SAFETY: its chain.
    let chain = unsafe { Chain::read(e, call, info.pNext, &[Is::EXPORT_FENCE_CREATE_INFO]) };
    let exports = chain
        .find(Is::EXPORT_FENCE_CREATE_INFO)
        // SAFETY: found in the caller's chain as this type.
        .map_or(0, |at| unsafe { at.cast::<VkExportFenceCreateInfo>().read() }.handleTypes.0);
    let fence = Fence {
        device: owner,
        exports,
        signalled: info.flags.contains(VkFenceCreateFlags::SIGNALED_BIT),
    };
    let id = number(e);
    e.card(card, |gpu, _| gpu.fences.insert(id, fence));
    // SAFETY: the caller's place for the handle.
    unsafe { put(pFence, handle(id)) }
}

#[fake(entry = vk::vkDestroyFence, on = fence)]
pub(super) extern "C" fn vkDestroyFence(e: &Provider<'_>, device: VkDevice, fence: VkFence, _pAllocator: *const VkAllocationCallbacks) {
    if let Some((owner, card)) = on_device(e, device, "vkDestroyFence")
        && !fence.is_null()
    {
        e.card(card, |gpu, out| gpu.destroy_fence(owner, id(fence), out));
    }
}

#[fake(entry = vk::vkWaitForFences, on = device)]
pub(super) unsafe extern "C" fn vkWaitForFences(e: &Provider<'_>, device: VkDevice, fenceCount: u32, pFences: *const VkFence, waitAll: VkBool32, timeout: u64) -> Result<VkResult, Refused> {
    let call = "vkWaitForFences";
    let (owner, card) = working(e, device, call)?;
    // SAFETY: the caller's array of `fenceCount` handles.
    let fences: Vec<u64> = unsafe { array(pFences, fenceCount) }.into_iter().map(id).collect();
    let known = e.card(card, |gpu, out| fences.iter().all(|f| gpu.get::<Fence>(owner, *f, call, out).is_some()));
    if !known {
        return Err(UNKNOWN);
    }
    until(e, (owner, card), call, Patience::of(timeout), |gpu, _| {
        let mut signalled = fences.iter().map(|f| gpu.fences.get(f).is_some_and(|f| f.signalled));
        if waitAll == 0 { signalled.any(|s| s) } else { signalled.all(|s| s) }
    })
}

#[fake(entry = vk::vkGetFenceStatus, on = fence)]
pub(super) extern "C" fn vkGetFenceStatus(e: &Provider<'_>, device: VkDevice, fence: VkFence) -> Result<VkResult, Refused> {
    let call = "vkGetFenceStatus";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    healthy(e, card, owner)?;
    let signalled = e.card(card, |gpu, out| gpu.get::<Fence>(owner, id(fence), call, out).map(|f| f.signalled));
    if signalled.ok_or(UNKNOWN)? {
        return Ok(OK);
    }
    e.nothing_yet();
    Ok(VkResult::NOT_READY)
}

#[fake(entry = vk::vkResetFences, on = device)]
pub(super) unsafe extern "C" fn vkResetFences(e: &Provider<'_>, device: VkDevice, fenceCount: u32, pFences: *const VkFence) -> Result<VkResult, Refused> {
    let call = "vkResetFences";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    // SAFETY: the caller's array of `fenceCount` handles.
    for fence in unsafe { array(pFences, fenceCount) } {
        e.card(card, |gpu, out| {
            if gpu.is_busy(id(fence)) {
                let why = format!("{call}: a submission that names fence {fence:p} has not ended");
                misuse(out, "vkResetFences-pFences-01123", why);
            }
            if let Some(f) = gpu.get::<Fence>(owner, id(fence), call, out) {
                f.signalled = false;
            }
        });
    }
    Ok(OK)
}

#[fake(entry = vk::vkGetFenceFdKHR, on = device)]
pub(super) unsafe extern "C" fn vkGetFenceFdKHR(e: &Provider<'_>, device: VkDevice, pGetFdInfo: *const VkFenceGetFdInfoKHR, pFd: *mut c_int) -> Result<VkResult, Refused> {
    let call = "vkGetFenceFdKHR";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    extended(e, owner, FENCE_FD, call)?;
    // SAFETY: the caller's structure.
    let asked = unsafe { structure(e, call, pGetFdInfo, VkStructureType::FENCE_GET_FD_INFO_KHR) }.ok_or(UNKNOWN)?;
    if asked.handleType != VkExternalFenceHandleTypeFlags::SYNC_FD_BIT {
        e.fail(format!("{call}: the simulated driver exports a fence as a sync file, and not as {:#x}", asked.handleType.0));
        return Err(UNKNOWN);
    }
    let may = e.card(card, |gpu, out| {
        let f = gpu.get::<Fence>(owner, id(asked.fence), call, out)?;
        if f.exports & asked.handleType.0 == 0 {
            let why = format!("{call}: fence {:p} was not made to be exported as a sync file", asked.fence);
            misuse(out, "VkFenceGetFdInfoKHR-handleType-01453", why);
            return None;
        }
        Some(())
    });
    may.ok_or(UNKNOWN)?;
    if pFd.is_null() {
        return Err(UNKNOWN);
    }
    let (file, fd) = e.memories().new_sync_file("vulkan").map_err(|_| no(VkResult::ERROR_TOO_MANY_OBJECTS))?;
    e.card(card, |gpu, out| gpu.fence_to_file(owner, id(asked.fence), &file, out));
    // SAFETY: the caller's place for the descriptor, which it closes.
    unsafe { put(pFd, fd.into_raw_fd()) }
}
