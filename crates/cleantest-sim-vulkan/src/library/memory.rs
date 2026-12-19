//! Device memory: allocated, mapped, exported as a descriptor, imported from one or from the
//! host's own pages.

use core::{
    ffi::{c_int, c_void},
    num::NonZeroI32,
    ptr::NonNull,
};
use std::os::fd::{BorrowedFd, FromRawFd as _, IntoRawFd as _, OwnedFd};

use cleantest_sim::{
    device::{Card, DeviceMemory, MapOptions, Outbox, Route, SharedKind},
    provider::{Provider, fake},
};
use devlib_vulkan as vk;
use devlib_vulkan::abi::{
    VK_WHOLE_SIZE, VkAllocationCallbacks, VkDevice, VkDeviceMemory, VkDeviceSize, VkExportMemoryAllocateInfo, VkExternalMemoryHandleTypeFlags as Handles, VkImportMemoryFdInfoKHR,
    VkImportMemoryHostPointerInfoEXT, VkMemoryAllocateInfo, VkMemoryDedicatedAllocateInfo, VkMemoryFdPropertiesKHR, VkMemoryGetFdInfoKHR, VkMemoryHostPointerPropertiesEXT, VkMemoryMapFlags, VkResult,
    VkStructureType,
};

use super::{Library, OK, Refused, UNKNOWN, extended, handle, id, no, number, on_device, put};
use crate::{
    chain::{Chain, structure},
    gpu::{Allocation, Bytes, Gpu, Memory, misuse},
    model::{self, CARD_HEAP, DMA_BUF, HOST_PAGE, MEMORY_FD, MEMORY_HOST, TYPES},
};

const NO_DEVICE_MEMORY: Refused = no(VkResult::ERROR_OUT_OF_DEVICE_MEMORY);

/// What an allocation is made of.
#[derive(Clone, Copy, Debug)]
enum Source {
    /// New memory.
    Fresh,
    /// A descriptor, of this handle type.
    Descriptor(Handles, c_int),
    /// The program's own pages.
    Pages(*mut c_void),
}

/// What the program asks for, read from the structure and its chain.
#[derive(Debug)]
struct Asked {
    size: u64,
    index: u32,
    exports: Handles,
    dedicated: Option<u64>,
    source: Source,
}

/// Reads what `vkAllocateMemory` was given.
///
/// # Safety
///
/// `info` is null or a live structure with a valid chain.
unsafe fn asked(e: &Provider<'_>, call: &str, info: *const VkMemoryAllocateInfo) -> Option<Asked> {
    use VkStructureType as Is;
    // SAFETY: the caller's structure.
    let info = unsafe { structure(e, call, info, Is::MEMORY_ALLOCATE_INFO) }?;
    let known = [
        Is::EXPORT_MEMORY_ALLOCATE_INFO,
        Is::MEMORY_DEDICATED_ALLOCATE_INFO,
        Is::IMPORT_MEMORY_FD_INFO_KHR,
        Is::IMPORT_MEMORY_HOST_POINTER_INFO_EXT,
    ];
    // SAFETY: its chain.
    let chain = unsafe { Chain::read(e, call, info.pNext, &known) };
    let exports = chain
        .find(Is::EXPORT_MEMORY_ALLOCATE_INFO)
        // SAFETY: found in the caller's chain as this type.
        .map(|at| unsafe { at.cast::<VkExportMemoryAllocateInfo>().read() }.handleTypes);
    let dedicated = chain
        .find(Is::MEMORY_DEDICATED_ALLOCATE_INFO)
        // SAFETY: as above.
        .map(|at| unsafe { at.cast::<VkMemoryDedicatedAllocateInfo>().read() });
    let descriptor = chain
        .find(Is::IMPORT_MEMORY_FD_INFO_KHR)
        // SAFETY: as above.
        .map(|at| unsafe { at.cast::<VkImportMemoryFdInfoKHR>().read() })
        .filter(|i| i.handleType != Handles::empty());
    let pages = chain
        .find(Is::IMPORT_MEMORY_HOST_POINTER_INFO_EXT)
        // SAFETY: as above.
        .map(|at| unsafe { at.cast::<VkImportMemoryHostPointerInfoEXT>().read() })
        .filter(|i| i.handleType != Handles::empty());
    let source = match (descriptor, pages) {
        (Some(d), _) => Source::Descriptor(d.handleType, d.fd),
        (None, Some(p)) => Source::Pages(p.pHostPointer),
        (None, None) => Source::Fresh,
    };
    Some(Asked {
        size: info.allocationSize,
        index: info.memoryTypeIndex,
        exports: exports.unwrap_or_default(),
        dedicated: dedicated.and_then(|d| [id(d.image), id(d.buffer)].into_iter().find(|id| *id != 0)),
        source,
    })
}

#[fake(entry = vk::vkAllocateMemory, on = device)]
pub(super) unsafe extern "C" fn vkAllocateMemory(
    e: &Provider<'_>,
    device: VkDevice,
    pAllocateInfo: *const VkMemoryAllocateInfo,
    _pAllocator: *const VkAllocationCallbacks,
    pMemory: *mut VkDeviceMemory,
) -> Result<VkResult, Refused> {
    let call = "vkAllocateMemory";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    // SAFETY: the caller's structure.
    let asked = unsafe { asked(e, call, pAllocateInfo) }.ok_or(UNKNOWN)?;
    let Some(kind) = TYPES.get(asked.index as usize).copied() else {
        e.card(card, |_, out| {
            misuse(out, "vkAllocateMemory-pAllocateInfo-01714", format!("{call}: the card has no memory type {}", asked.index));
        });
        return Err(UNKNOWN);
    };
    let charge = if matches!(asked.source, Source::Fresh) { asked.size.next_multiple_of(kind.page()) } else { 0 };
    let (full, uuid) = e.card(card, |gpu, out| {
        let full = matches!(out.reach::<Allocation>(), Some(Allocation::Full));
        check(&asked, kind, out);
        (full || !gpu.fits(kind.heap, charge, out) || charge > model::LARGEST, gpu.uuid.clone())
    });
    if full || kind.heap == CARD_HEAP && e.state(|l: &mut Library| l.spent) {
        return Err(NO_DEVICE_MEMORY);
    }
    if asked.size == 0 {
        return Err(UNKNOWN);
    }

    let (bytes, imported) = match asked.source {
        Source::Fresh => (Bytes::Device(fresh(e, &uuid, kind, charge)?), Handles::empty()),
        Source::Descriptor(handle, fd) => {
            let device_extensions = if handle == Handles::DMA_BUF_BIT_EXT { DMA_BUF } else { MEMORY_FD };
            extended(e, owner, device_extensions, "an import of memory")?;
            let memory = import(e, handle, fd, &asked, &uuid)?;
            (memory, handle)
        }
        Source::Pages(at) => {
            extended(e, owner, MEMORY_HOST, "an import of host memory")?;
            (pages(e, card, at, &asked)?, Handles::HOST_ALLOCATION_BIT_EXT)
        }
    };
    let memory = Memory {
        device: owner,
        bytes,
        size: asked.size,
        charge,
        index: asked.index,
        exports: asked.exports.0,
        imported: imported.0,
        dedicated: asked.dedicated,
        mapped: false,
        lent: imported == Handles::DMA_BUF_BIT_EXT,
    };
    let id = number(e);
    e.card(card, |gpu, _| gpu.hold(id, memory));
    // SAFETY: the caller's place for the handle.
    unsafe { put(pMemory, handle(id)) }
}

/// The rules an allocation breaks by what it asks for alone.
fn check(asked: &Asked, kind: model::Type, out: &mut Outbox<'_, Gpu>) {
    let call = "vkAllocateMemory";
    if asked.size == 0 {
        misuse(out, "VkMemoryAllocateInfo-allocationSize-07897", format!("{call}: the size is 0"));
    }
    if asked.size > model::HEAPS[kind.heap as usize] {
        misuse(
            out,
            "vkAllocateMemory-pAllocateInfo-01713",
            format!("{call}: {} bytes are more than the heap of memory type {} has", asked.size, asked.index),
        );
    }
}

/// New memory of `bytes` bytes, where its type lies and as the program may see it.
fn fresh(e: &Provider<'_>, uuid: &str, kind: model::Type, bytes: u64) -> Result<DeviceMemory, Refused> {
    let how = match (kind.heap == CARD_HEAP, kind.is_visible()) {
        (true, true) => MapOptions::new().on(uuid),
        (true, false) => MapOptions::new().device_only().on(uuid),
        (false, true) => MapOptions::new(),
        (false, false) => MapOptions::new().device_only(),
    };
    let bytes = usize::try_from(bytes).map_err(|_| NO_DEVICE_MEMORY)?;
    Ok(e.memories().map_with("vkAllocateMemory", bytes, how))
}

/// Leaves the process without the card's memory, as a refused import does on the real driver:
/// every device of every instance is then refused it, until some is freed or a device is
/// destroyed. `surely` where the real one did so each time, and by a drawn chance elsewhere.
pub(super) fn spend(e: &Provider<'_>, surely: bool) {
    if surely || e.random("vulkan: a refused import", |r| r.next_u64()).is_multiple_of(2) {
        e.state(|l: &mut Library| l.spent = true);
    }
}

/// Opens the memory behind a descriptor, which the driver takes over, and closes, when it succeeds.
fn import(e: &Provider<'_>, handle: Handles, fd: c_int, asked: &Asked, uuid: &str) -> Result<Bytes, Refused> {
    if fd < 0 {
        return Err(no(VkResult::ERROR_INVALID_EXTERNAL_HANDLE));
    }
    // SAFETY: not negative; the program gives an open descriptor for the call, and one that is not
    // open is refused by the calls that look at it.
    let lent = unsafe { BorrowedFd::borrow_raw(fd) };
    let on_card = TYPES[asked.index as usize].heap == CARD_HEAP;
    let memory = if handle == Handles::DMA_BUF_BIT_EXT {
        let exported = e.memories().dma_buf(lent).ok_or(NO_DEVICE_MEMORY)?;
        let memory = exported.memory().clone();
        if asked.size > memory.len() as u64 || (memory.device() == Some(uuid)) != on_card {
            return Err(NO_DEVICE_MEMORY);
        }
        memory
    } else {
        let shared = e.memories().shared(lent).map_err(|_| {
            spend(e, on_card);
            NO_DEVICE_MEMORY
        })?;
        let here = shared.device.as_deref().is_none_or(|d| d == uuid);
        if shared.kind != SharedKind::Memory || asked.size > shared.len as u64 || !here || shared.device.is_some() != on_card {
            spend(e, false);
            return Err(NO_DEVICE_MEMORY);
        }
        e.memories().import_shared("vkAllocateMemory", lent, how_seen(asked.index, uuid)).map_err(|_| NO_DEVICE_MEMORY)?
    };
    // SAFETY: a successful import takes the number over from the program, which gave it.
    drop(unsafe { OwnedFd::from_raw_fd(fd) });
    Ok(Bytes::Device(memory))
}

/// How memory of type `index` is seen once it is imported.
fn how_seen(index: u32, uuid: &str) -> MapOptions {
    let kind = TYPES[index as usize];
    let how = if kind.heap == CARD_HEAP { MapOptions::new().on(uuid) } else { MapOptions::new() };
    if kind.is_visible() { how } else { how.device_only() }
}

/// Takes in the program's own pages.
fn pages(e: &Provider<'_>, card: Card<Gpu>, at: *mut c_void, asked: &Asked) -> Result<Bytes, Refused> {
    let call = "vkAllocateMemory";
    let breaks = [
        (
            !(at.addr() as u64).is_multiple_of(HOST_PAGE) || at.is_null(),
            "VkImportMemoryHostPointerInfoEXT-pHostPointer-01749",
            "the host pointer is not aligned to a page",
        ),
        (
            !asked.size.is_multiple_of(HOST_PAGE),
            "VkMemoryAllocateInfo-allocationSize-01745",
            "the length of the host memory is not whole pages",
        ),
        (
            model::HOST_POINTER & (1 << asked.index) == 0,
            "VkMemoryAllocateInfo-memoryTypeIndex-01744",
            "the memory type is none the driver offers a host pointer",
        ),
    ];
    let mut broken = false;
    for (_, rule, why) in breaks.iter().filter(|(b, ..)| *b) {
        broken = true;
        e.card(card, |_, out| misuse(out, rule, format!("{call}: {why}")));
    }
    let start = NonNull::new(at.cast::<u8>()).filter(|_| !broken).ok_or(no(VkResult::ERROR_INVALID_EXTERNAL_HANDLE))?;
    let len = usize::try_from(asked.size).map_err(|_| NO_DEVICE_MEMORY)?;
    // SAFETY: the specification makes the program keep these pages mapped until the memory is
    // freed, which releases them.
    let memory = unsafe { e.memories().register_memory("vkAllocateMemory", start, len) };
    Ok(Bytes::Program(memory))
}

#[fake(entry = vk::vkFreeMemory, on = memory)]
pub(super) extern "C" fn vkFreeMemory(e: &Provider<'_>, device: VkDevice, memory: VkDeviceMemory, _pAllocator: *const VkAllocationCallbacks) {
    let Some((owner, card)) = on_device(e, device, "vkFreeMemory") else { return };
    if memory.is_null() {
        return;
    }
    match e.card(card, |gpu, out| gpu.free(owner, id(memory), out)) {
        Some(Bytes::Device(bytes)) => {
            if bytes.device().is_some() {
                e.state(|l: &mut Library| l.spent = false);
            }
            bytes.retire();
        }
        Some(Bytes::Program(pages)) => pages.release(),
        None => {}
    }
}

#[fake(entry = vk::vkMapMemory, on = memory)]
pub(super) unsafe extern "C" fn vkMapMemory(
    e: &Provider<'_>,
    device: VkDevice,
    memory: VkDeviceMemory,
    offset: VkDeviceSize,
    size: VkDeviceSize,
    flags: VkMemoryMapFlags,
    ppData: *mut *mut c_void,
) -> Result<VkResult, Refused> {
    let call = "vkMapMemory";
    let failed = no(VkResult::ERROR_MEMORY_MAP_FAILED);
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    if flags.0 != 0 {
        e.fail(format!("{call} was given flags {:#x}, and the simulated driver has none", flags.0));
    }
    let start = e.card(card, |gpu, out| {
        let m = gpu.get::<Memory>(owner, id(memory), call, out)?;
        let left = m.size.saturating_sub(offset);
        let breaks = [
            (m.mapped, "vkMapMemory-memory-00678", "is mapped already"),
            (offset >= m.size, "vkMapMemory-offset-00679", "ends before the offset"),
            (size == 0, "vkMapMemory-size-00680", "was to be mapped for no byte"),
            (size != VK_WHOLE_SIZE && size > left, "vkMapMemory-size-00681", "ends before the range does"),
            (!TYPES[m.index as usize].is_visible(), "vkMapMemory-memory-00682", "is of a type the host does not see"),
        ];
        let broken: Vec<_> = breaks.iter().filter(|(b, ..)| *b).collect();
        for (_, rule, why) in &broken {
            misuse(out, rule, format!("{call}: memory {memory:p} {why}"));
        }
        if !broken.is_empty() {
            return None;
        }
        m.mapped = true;
        Some(match &m.bytes {
            Bytes::Device(d) => d.address(),
            Bytes::Program(p) => p.address(),
        })
    });
    let at = start.ok_or(failed)?.as_ptr().wrapping_add(usize::try_from(offset).map_err(|_| failed)?);
    // SAFETY: the caller's place for the address.
    unsafe { put(ppData, at.cast()) }
}

#[fake(entry = vk::vkUnmapMemory, on = memory)]
pub(super) extern "C" fn vkUnmapMemory(e: &Provider<'_>, device: VkDevice, memory: VkDeviceMemory) {
    let call = "vkUnmapMemory";
    let Some((owner, card)) = on_device(e, device, call) else { return };
    e.card(card, |gpu, out| {
        let Some(m) = gpu.get::<Memory>(owner, id(memory), call, out) else { return };
        if !core::mem::take(&mut m.mapped) {
            misuse(out, "vkUnmapMemory-memory-00689", format!("{call}: memory {memory:p} is not mapped"));
        }
    });
}

#[fake(entry = vk::vkGetMemoryFdKHR, on = device)]
pub(super) unsafe extern "C" fn vkGetMemoryFdKHR(e: &Provider<'_>, device: VkDevice, pGetFdInfo: *const VkMemoryGetFdInfoKHR, pFd: *mut c_int) -> Result<VkResult, Refused> {
    let call = "vkGetMemoryFdKHR";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    extended(e, owner, MEMORY_FD, call)?;
    // SAFETY: the caller's structure.
    let asked = unsafe { structure(e, call, pGetFdInfo, VkStructureType::MEMORY_GET_FD_INFO_KHR) }.ok_or(UNKNOWN)?;
    let dma_buf = asked.handleType == Handles::DMA_BUF_BIT_EXT;
    let found = e.card(card, |gpu, out| {
        let m = gpu.get::<Memory>(owner, id(asked.memory), call, out)?;
        if m.exports & asked.handleType.0 == 0 {
            let why = format!("{call}: memory {:p} was not made to be exported as {:#x}", asked.memory, asked.handleType.0);
            misuse(out, "VkMemoryGetFdInfoKHR-handleType-00671", why);
            return None;
        }
        m.lent |= dma_buf;
        match &m.bytes {
            Bytes::Device(d) => Some((d.clone(), TYPES[m.index as usize].heap == CARD_HEAP)),
            Bytes::Program(_) => None,
        }
    });
    let (memory, on_card) = found.ok_or(UNKNOWN)?;
    let fd = if dma_buf {
        // The driver has no pages to give another device for the card's memory: it answers ENOMEM.
        e.memories().export_dma_buf(&memory, "drm", if on_card { Route::DeviceOnly } else { Route::Pages })
    } else {
        e.memories().export_shared(&memory)
    };
    let fd = fd.map_err(|_| no(VkResult::ERROR_TOO_MANY_OBJECTS))?;
    if pFd.is_null() {
        return Err(UNKNOWN);
    }
    // SAFETY: the caller's place for the descriptor, which it closes.
    unsafe { put(pFd, fd.into_raw_fd()) }
}

#[fake(entry = vk::vkGetMemoryFdPropertiesKHR, on = device)]
pub(super) unsafe extern "C" fn vkGetMemoryFdPropertiesKHR(
    e: &Provider<'_>,
    device: VkDevice,
    handleType: Handles,
    fd: c_int,
    pMemoryFdProperties: *mut VkMemoryFdPropertiesKHR,
) -> Result<VkResult, Refused> {
    let call = "vkGetMemoryFdPropertiesKHR";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    extended(e, owner, MEMORY_FD, call)?;
    if handleType != Handles::DMA_BUF_BIT_EXT {
        e.card(card, |_, out| {
            let why = format!("{call}: a descriptor of type {:#x} has no properties to ask for", handleType.0);
            misuse(out, "vkGetMemoryFdPropertiesKHR-handleType-00674", why);
        });
        return Err(no(VkResult::ERROR_INVALID_EXTERNAL_HANDLE));
    }
    if fd < 0 {
        return Err(no(VkResult::ERROR_INVALID_EXTERNAL_HANDLE));
    }
    let uuid = e.card(card, |gpu, _| gpu.uuid.clone());
    // SAFETY: not negative, and the program's to lend for the call.
    let exported = e.memories().dma_buf(unsafe { BorrowedFd::borrow_raw(fd) });
    // What is no dma-buf is answered with success and no type, as the driver answers it.
    let types = exported.map_or(0, |x| if x.memory().device() == Some(uuid.as_str()) { model::CARD_DMA_BUF } else { model::HOST_DMA_BUF });
    // SAFETY: the caller's structure.
    unsafe { answer_types(e, call, pMemoryFdProperties, VkStructureType::MEMORY_FD_PROPERTIES_KHR, |p| p.memoryTypeBits = types) }
}

#[fake(entry = vk::vkGetMemoryHostPointerPropertiesEXT, on = device)]
pub(super) unsafe extern "C" fn vkGetMemoryHostPointerPropertiesEXT(
    e: &Provider<'_>,
    device: VkDevice,
    handleType: Handles,
    pHostPointer: *const c_void,
    pMemoryHostPointerProperties: *mut VkMemoryHostPointerPropertiesEXT,
) -> Result<VkResult, Refused> {
    let call = "vkGetMemoryHostPointerPropertiesEXT";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    extended(e, owner, MEMORY_HOST, call)?;
    if handleType != Handles::HOST_ALLOCATION_BIT_EXT {
        return Err(no(VkResult::ERROR_INVALID_EXTERNAL_HANDLE));
    }
    if !(pHostPointer.addr() as u64).is_multiple_of(HOST_PAGE) {
        e.card(card, |_, out| {
            let why = format!("{call}: {pHostPointer:p} is not aligned to a page");
            misuse(out, "vkGetMemoryHostPointerPropertiesEXT-pHostPointer-01753", why);
        });
    }
    let is = VkStructureType::MEMORY_HOST_POINTER_PROPERTIES_EXT;
    // SAFETY: the caller's structure.
    unsafe { answer_types(e, call, pMemoryHostPointerProperties, is, |p| p.memoryTypeBits = model::HOST_POINTER) }
}

/// Answers the memory types in a structure the program gave.
///
/// # Safety
///
/// `at` is null or a live structure that begins with its type.
unsafe fn answer_types<T: Copy>(e: &Provider<'_>, call: &str, at: *mut T, is: VkStructureType, with: impl FnOnce(&mut T)) -> Result<VkResult, NonZeroI32> {
    // SAFETY: the caller's.
    let mut answer = unsafe { structure(e, call, at.cast_const(), is) }.ok_or(UNKNOWN)?;
    with(&mut answer);
    // SAFETY: the caller's, read above.
    unsafe { at.write(answer) };
    Ok(OK)
}
