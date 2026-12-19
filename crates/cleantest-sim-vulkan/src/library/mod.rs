//! `libvulkan.so.1`: the functions a program calls, each of which finds the card its handle is on
//! and tells it what the C function says.
//!
//! A handle the library never gave, or gave and took back, is undefined behaviour in C; here it
//! fails the test and answers `ERROR_UNKNOWN`, or nothing where the function answers nothing.

mod device;
mod images;
mod instance;
mod memory;
mod physical;
mod record;
mod submit;
mod sync;

use core::{
    ffi::{CStr, c_char, c_void},
    num::NonZeroI32,
    ptr,
    time::Duration,
};
use std::collections::BTreeMap;

use cleantest_sim::{
    device::{Card, Health, Outbox},
    provider::{Provider, library_fakes},
};
use devlib_vulkan::abi::{VkDevice, VkResult};
use worldports::prelude::*;

use crate::{
    gpu::Gpu,
    model::{DMA_BUF, EXTENSIONS, FENCE_FD, MEMORY_FD, MEMORY_HOST, MODIFIERS, SEMAPHORE_FD},
};
use {device::*, images::*, instance::*, memory::*, physical::*, record::*, submit::*, sync::*};

/// Writes the library's block, and the list `vkGetDeviceProcAddr` looks names up in.
macro_rules! library {
    (loader: [$($global:ident),* $(,)?], device: [$($function:ident),* $(,)?] $(,)?) => {
        library_fakes! {
            /// The Vulkan loader and driver, simulated, with the GPU they drive.
            name: PROVIDERS,
            "libvulkan.so.1": {
                fakes: [
                    $({ symbol: $global, function: $global },)*
                    $({ symbol: $function, function: $function }),*
                ],
            },
            cards: [Gpu],
        }

        /// Each function of a device by its name, and where it is.
        const FUNCTIONS: &[(&str, Address)] = &[$((stringify!($function), Address($function as *const ()))),*];
    };
}

/// Where a function is.
#[derive(Clone, Copy, Debug)]
struct Address(*const ());

// SAFETY: the address of a function, which nothing here reads or writes through.
unsafe impl Sync for Address {}

library! {
    loader: [
        vkEnumerateInstanceVersion,
        vkGetDeviceProcAddr,
        vkEnumerateInstanceExtensionProperties,
        vkCreateInstance,
        vkDestroyInstance,
        vkEnumeratePhysicalDevices,
        vkGetPhysicalDeviceProperties2,
        vkGetPhysicalDeviceMemoryProperties2,
        vkGetPhysicalDeviceQueueFamilyProperties2,
        vkGetPhysicalDeviceFeatures2,
        vkEnumerateDeviceExtensionProperties,
        vkGetPhysicalDeviceExternalBufferProperties,
        vkGetPhysicalDeviceExternalSemaphoreProperties,
        vkGetPhysicalDeviceFormatProperties2,
        vkGetPhysicalDeviceImageFormatProperties2,
        vkCreateDevice,
    ],
    device: [
        vkDestroyDevice,
        vkDeviceWaitIdle,
        vkGetDeviceQueue2,
        vkGetDeviceBufferMemoryRequirements,
        vkAllocateMemory,
        vkFreeMemory,
        vkMapMemory,
        vkUnmapMemory,
        vkGetMemoryFdKHR,
        vkGetMemoryFdPropertiesKHR,
        vkGetMemoryHostPointerPropertiesEXT,
        vkCreateBuffer,
        vkDestroyBuffer,
        vkBindBufferMemory2,
        vkCreateImage,
        vkDestroyImage,
        vkGetImageMemoryRequirements2,
        vkBindImageMemory2,
        vkGetImageSubresourceLayout,
        vkGetImageDrmFormatModifierPropertiesEXT,
        vkCreateSemaphore,
        vkDestroySemaphore,
        vkGetSemaphoreFdKHR,
        vkImportSemaphoreFdKHR,
        vkSignalSemaphore,
        vkWaitSemaphores,
        vkGetSemaphoreCounterValue,
        vkQueueSubmit2,
        vkQueueWaitIdle,
        vkCreateCommandPool,
        vkDestroyCommandPool,
        vkAllocateCommandBuffers,
        vkFreeCommandBuffers,
        vkBeginCommandBuffer,
        vkEndCommandBuffer,
        vkCmdPipelineBarrier2,
        vkCmdFillBuffer,
        vkCmdCopyBuffer,
        vkCmdCopyBufferToImage,
        vkCmdCopyImageToBuffer,
        vkCreateFence,
        vkDestroyFence,
        vkWaitForFences,
        vkGetFenceStatus,
        vkResetFences,
        vkGetFenceFdKHR,
    ],
}

/// The functions a device has only with an extension, and the extension's bit.
const EXTENDED: [(&str, u8); 7] = [
    ("vkGetMemoryFdKHR", MEMORY_FD),
    ("vkGetMemoryFdPropertiesKHR", MEMORY_FD),
    ("vkGetMemoryHostPointerPropertiesEXT", MEMORY_HOST),
    ("vkGetImageDrmFormatModifierPropertiesEXT", MODIFIERS),
    ("vkGetSemaphoreFdKHR", SEMAPHORE_FD),
    ("vkImportSemaphoreFdKHR", SEMAPHORE_FD),
    ("vkGetFenceFdKHR", FENCE_FD),
];

/// Answers a device's entry, or null for one it does not have: a name that is none, or a command
/// of an extension it was made without. It calls into no world, as a device's handle itself holds
/// the extensions.
pub(super) unsafe extern "C" fn vkGetDeviceProcAddr(device: *mut c_void, name: *const c_char) -> *const c_void {
    if name.is_null() {
        return ptr::null();
    }
    // SAFETY: the caller's C string.
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    let missing = EXTENDED.iter().any(|(n, needs)| n.as_bytes() == name && extensions(device.addr() as u64) & needs == 0);
    let found = FUNCTIONS.iter().find(|(n, _)| n.as_bytes() == name);
    found.filter(|_| !missing).map_or(ptr::null(), |(_, at)| at.0.cast())
}

/// A call's refusal, as the program is answered it.
type Refused = NonZeroI32;
/// What a fake answers.
type Answer = Result<VkResult, Refused>;

const OK: VkResult = VkResult::SUCCESS;

/// The refusal `code`, which is a negative one.
const fn no(code: VkResult) -> Refused {
    match NonZeroI32::new(code.0) {
        Some(code) => code,
        None => panic!("a refusal is not `SUCCESS`"),
    }
}

/// What a call answers that the specification says must not be made.
const UNKNOWN: Refused = no(VkResult::ERROR_UNKNOWN);
const DEVICE_LOST: Refused = no(VkResult::ERROR_DEVICE_LOST);

/// An object that a call is made on: one that tells the card, where all the others are known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Instance,
    Physical,
    Device,
    Queue,
    CommandBuffer,
}

/// Where such an object is.
#[derive(Clone, Copy, Debug)]
struct Place {
    kind: Kind,
    /// Its card: `None` of an instance.
    card: Option<Card<Gpu>>,
    /// What it was made from: a device's instance, a queue's device.
    parent: u64,
    /// It was made in a forked child, and not in the process the test began as.
    child: bool,
}

/// What the library holds in one world.
#[derive(Clone, Debug, Default)]
struct Library {
    last: u64,
    places: BTreeMap<u64, Place>,
    /// No more of the card's memory is to be had in this process, as after some refused imports,
    /// until some is freed or a device is destroyed.
    spent: bool,
}

/// A number no object of the world has had. The numbers look like the addresses the driver's
/// handles are.
fn number(e: &Provider<'_>) -> u64 {
    e.state(|l: &mut Library| {
        l.last += 1;
        0x5c_0000_0000 + (l.last << 6)
    })
}

/// A device's number, which holds its extensions for [`vkGetDeviceProcAddr`].
fn device_number(e: &Provider<'_>, extensions: u8) -> u64 {
    e.state(|l: &mut Library| {
        l.last += 1;
        0x6000_0000_0000 + (l.last << 16) + (u64::from(extensions) << 4)
    })
}

/// The extensions a device's number holds.
const fn extensions(device: u64) -> u8 {
    ((device >> 4) & 0xff) as u8
}

/// The program's handle for object `id`.
fn handle<T>(id: u64) -> *mut T {
    ptr::without_provenance_mut(usize::try_from(id).unwrap_or(usize::MAX))
}
/// The number a handle is.
fn id<T>(handle: *mut T) -> u64 {
    handle.addr() as u64
}

/// Takes in an object that calls are made on.
fn place(e: &Provider<'_>, id: u64, kind: Kind, card: Option<Card<Gpu>>, parent: u64) {
    let child = e.is_forked_child();
    e.state(|l: &mut Library| l.places.insert(id, Place { kind, card, parent, child }));
}

/// The object a call is made on, and its place.
fn find<T>(e: &Provider<'_>, handle: *mut T, kind: Kind, call: &str) -> Option<(u64, Place)> {
    let id = id(handle);
    let found = e.state(|l: &mut Library| l.places.get(&id).copied()).filter(|p| p.kind == kind);
    let Some(place) = found else {
        e.fail(format!("{call} was given {handle:p}, which is no live {kind:?} of libvulkan"));
        return None;
    };
    if place.child != e.is_forked_child() {
        e.fail(format!(
            "{call} was called in another process than the {kind:?} was made in: the driver's state does not survive a fork"
        ));
        return None;
    }
    Some((id, place))
}

/// As [`find`], for an object of a card.
fn on_card<T>(e: &Provider<'_>, handle: *mut T, kind: Kind, call: &str) -> Option<(u64, Card<Gpu>, u64)> {
    let (id, place) = find(e, handle, kind, call)?;
    let card = place.card?;
    if matches!(e.memories().health(&e.card(card, |gpu, _| gpu.uuid.clone())), Health::Lost) {
        e.card(card, |gpu, _| gpu.lose_all());
    }
    Some((id, card, place.parent))
}

/// The device a call is made on.
fn on_device(e: &Provider<'_>, device: VkDevice, call: &str) -> Option<(u64, Card<Gpu>)> {
    on_card(e, device, Kind::Device, call).map(|(id, card, _)| (id, card))
}

/// As [`on_device`], for a call that a lost device refuses.
fn working(e: &Provider<'_>, device: VkDevice, call: &str) -> Result<(u64, Card<Gpu>), Refused> {
    let (id, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    healthy(e, card, id)?;
    Ok((id, card))
}

fn healthy(e: &Provider<'_>, card: Card<Gpu>, device: u64) -> Result<(), Refused> {
    let lost = e.card(card, |gpu, _| gpu.device(device).is_some_and(|d| d.lost));
    if lost { Err(DEVICE_LOST) } else { Ok(()) }
}

/// How long a call waits.
#[derive(Clone, Copy, Debug)]
enum Patience {
    /// So many nanoseconds, after which it answers `TIMEOUT`.
    Nanos(u64),
    /// Until it is done.
    Endless,
}

impl Patience {
    const fn of(timeout: u64) -> Self {
        if timeout == u64::MAX { Self::Endless } else { Self::Nanos(timeout) }
    }
}

/// Waits until `done`, as the call `call` does on a real card. One that would wait for good
/// fails the test after a minute of the world's time.
fn until(e: &Provider<'_>, (device, card): (u64, Card<Gpu>), call: &str, patience: Patience, mut done: impl FnMut(&mut Gpu, &mut Outbox<'_, Gpu>) -> bool) -> Answer {
    const MOST: Duration = Duration::from_mins(1);
    const LONGEST: Duration = Duration::from_millis(1);
    let start = e.clock().now();
    let end = match patience {
        Patience::Nanos(n) => start.checked_add(Duration::from_nanos(n)),
        Patience::Endless => None,
    };
    let mut look = Duration::from_micros(1);
    loop {
        if e.card(card, &mut done) {
            return Ok(OK);
        }
        healthy(e, card, device)?;
        let now = e.clock().now();
        if end.is_some_and(|end| now >= end) {
            e.nothing_yet();
            return Ok(VkResult::TIMEOUT);
        }
        if now >= start + MOST {
            e.fail(format!("{call} waits for good: what it waits for has not come in {MOST:?}"));
            return Err(DEVICE_LOST);
        }
        let next = now + look;
        e.clock().sleep_by(end.map_or(next, |end| next.min(end)));
        look = (look * 2).min(LONGEST);
    }
}

/// Stores through an out argument. A null one is a misuse.
///
/// # Safety
///
/// `at` is null or valid for the write.
unsafe fn put<T>(at: *mut T, value: T) -> Answer {
    if at.is_null() {
        return Err(UNKNOWN);
    }
    // SAFETY: the caller's.
    unsafe { at.write(value) };
    Ok(OK)
}

/// Answers a list the two-call way: its length where `into` is null, else as much as fits, and
/// `INCOMPLETE` where that is not all.
///
/// # Safety
///
/// `count` is valid for reads and writes, and `into` is null or valid for writes of `*count`.
unsafe fn put_list<T: Copy>(count: *mut u32, into: *mut T, list: &[T]) -> Answer {
    let all = u32::try_from(list.len()).unwrap_or(u32::MAX);
    if count.is_null() {
        return Err(UNKNOWN);
    }
    if into.is_null() {
        // SAFETY: the caller's.
        unsafe { count.write(all) };
        return Ok(OK);
    }
    // SAFETY: the caller's.
    let room = unsafe { count.read() }.min(all);
    for (i, value) in list.iter().take(room as usize).enumerate() {
        // SAFETY: the caller's: below the count it gave.
        unsafe { into.wrapping_add(i).write(*value) };
    }
    // SAFETY: the caller's.
    unsafe { count.write(room) };
    Ok(if room < all { VkResult::INCOMPLETE } else { OK })
}

/// The bit of extension `name`.
fn extension(name: &CStr) -> Option<u8> {
    EXTENSIONS.iter().position(|(n, _)| *n == name).map(|i| 1 << i)
}

/// Whether a device has the extension of a call it was given, which a table would not have
/// offered it.
fn extended(e: &Provider<'_>, device: u64, needs: u8, call: &str) -> Result<(), Refused> {
    if extensions(device) & needs != 0 {
        return Ok(());
    }
    e.fail(format!("{call} was called on a device made without the extension it belongs to"));
    Err(UNKNOWN)
}

/// Whether a set of extensions has every one that another of it needs.
const fn is_whole(extensions: u8) -> bool {
    extensions & DMA_BUF == 0 || extensions & MEMORY_FD != 0
}
