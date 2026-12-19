//! What the simulated GPU is: an RTX A1000 as driver 580.196.07 shows it, and the times its work
//! takes.

use core::{ffi::CStr, time::Duration};

use cleantest_sim::device::Window;
use devlib_vulkan::abi::{ApiConstants, VkExternalMemoryHandleTypeFlags, VkFormat, VkMemoryPropertyFlags, VkQueueFlags};

use crate::layout::{HIGHEST, LINEAR, TILED};

/// `VK_MAKE_API_VERSION(0, 1, 4, 312)`.
pub(crate) const API: u32 = 1 << 22 | 4 << 12 | 312;
/// 580.196.07, packed as NVIDIA packs it.
pub(crate) const DRIVER: u32 = 2_435_908_032;
pub(crate) const VENDOR: u32 = 0x10de;
pub(crate) const DEVICE: u32 = 0x25b0;
pub(crate) const NAME: &CStr = c"NVIDIA RTX A1000";
/// The driver's identity, which two processes that share memory compare.
pub(crate) const DRIVER_UUID: [u8; 16] = [0x75, 0xd4, 0xe2, 0x84, 0x3c, 0x58, 0x50, 0x9f, 0x9e, 0xc3, 0x29, 0xf8, 0xfc, 0x7e, 0xb0, 0x0a];

/// The largest allocation.
pub(crate) const LARGEST: u64 = 0xffe0_0000;
/// The alignment of a host pointer that is imported, and of its length.
pub(crate) const HOST_PAGE: u64 = 4096;

/// The heaps: the card's memory, then the host's.
pub(crate) const HEAPS: [u64; 2] = [8_585_740_288, 98_969_060_352];
pub(crate) const CARD_HEAP: u32 = 0;
pub(crate) const HOST_HEAP: u32 = 1;

/// A memory type.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Type {
    pub(crate) heap: u32,
    pub(crate) properties: VkMemoryPropertyFlags,
}

impl Type {
    const fn new(heap: u32, properties: u32) -> Self {
        Self {
            heap,
            properties: VkMemoryPropertyFlags(properties),
        }
    }
    pub(crate) const fn is_visible(self) -> bool {
        self.properties.0 & VkMemoryPropertyFlags::HOST_VISIBLE_BIT.0 != 0
    }
    /// What the driver rounds an allocation up to: the card's page, or the host's.
    pub(crate) const fn page(self) -> u64 {
        if self.heap == HOST_HEAP && self.is_visible() { 4096 } else { 65_536 }
    }
}

const LOCAL: u32 = VkMemoryPropertyFlags::DEVICE_LOCAL_BIT.0;
const COHERENT: u32 = VkMemoryPropertyFlags::HOST_VISIBLE_BIT.0 | VkMemoryPropertyFlags::HOST_COHERENT_BIT.0;
const CACHED: u32 = VkMemoryPropertyFlags::HOST_CACHED_BIT.0;

/// The memory types, in the driver's order.
pub(crate) const TYPES: [Type; 6] = [
    Type::new(HOST_HEAP, 0),
    Type::new(CARD_HEAP, LOCAL),
    Type::new(CARD_HEAP, LOCAL),
    Type::new(HOST_HEAP, COHERENT),
    Type::new(HOST_HEAP, COHERENT | CACHED),
    Type::new(CARD_HEAP, LOCAL | COHERENT),
];

/// The types a buffer, or a linear image, may lie in.
pub(crate) const fn buffer_types(shared: bool) -> u32 {
    if shared { 0x1b } else { 0x3b }
}
/// The types a tiled image may lie in.
pub(crate) const TILED_TYPES: u32 = 0x3;
/// The types a dma-buf of the card's memory may be imported as, and one of the host's.
pub(crate) const CARD_DMA_BUF: u32 = 0x3;
pub(crate) const HOST_DMA_BUF: u32 = 0x11;
/// The types the host's own pages may be imported as.
pub(crate) const HOST_POINTER: u32 = 0x18;
/// What a buffer's size is rounded up to, and aligned to.
pub(crate) const BUFFER_ALIGNMENT: u64 = 16;

/// A queue family: what its queues do, how many there are, and the bits of a timestamp.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Family {
    pub(crate) flags: VkQueueFlags,
    pub(crate) count: u32,
    pub(crate) timestamp: u32,
}

const fn family(flags: u32, count: u32, timestamp: u32) -> Family {
    Family {
        flags: VkQueueFlags(flags),
        count,
        timestamp,
    }
}

pub(crate) const FAMILIES: [Family; 6] = [
    family(0xf, 16, 64),
    family(0xc, 2, 64),
    family(0xe, 8, 64),
    family(0x2c, 2, 32),
    family(0x4c, 1, 32),
    family(0x10c, 1, 64),
];

/// The device extensions: each one's name and revision. A set of them is a byte, one bit each.
pub(crate) const EXTENSIONS: [(&CStr, u32); 8] = [
    (c"VK_KHR_external_memory_fd", 1),
    (c"VK_EXT_external_memory_dma_buf", 1),
    (c"VK_EXT_external_memory_host", 1),
    (c"VK_EXT_image_drm_format_modifier", 2),
    (c"VK_KHR_external_semaphore_fd", 1),
    (c"VK_KHR_external_fence_fd", 1),
    (c"VK_EXT_queue_family_foreign", 1),
    (c"VK_EXT_memory_budget", 1),
];
pub(crate) const MEMORY_FD: u8 = 1;
pub(crate) const DMA_BUF: u8 = 1 << 1;
pub(crate) const MEMORY_HOST: u8 = 1 << 2;
pub(crate) const MODIFIERS: u8 = 1 << 3;
pub(crate) const SEMAPHORE_FD: u8 = 1 << 4;
pub(crate) const FENCE_FD: u8 = 1 << 5;
pub(crate) const FOREIGN: u8 = 1 << 6;

/// The handle types memory is shared as, each alone.
pub(crate) const SHARED_AS: [VkExternalMemoryHandleTypeFlags; 2] = [VkExternalMemoryHandleTypeFlags::OPAQUE_FD_BIT, VkExternalMemoryHandleTypeFlags::DMA_BUF_BIT_EXT];

/// The modifiers of an image, in the driver's order: the highest block first, linear last.
pub(crate) fn modifiers() -> impl Iterator<Item = u64> {
    (0..=HIGHEST).rev().map(|h| TILED + u64::from(h)).chain([LINEAR])
}

/// What an image of `format` and `modifier` can be used for, as `VkFormatFeatureFlags`.
pub(crate) const fn features(format: VkFormat, modifier: u64) -> u32 {
    // `COLOR_ATTACHMENT_BIT | COLOR_ATTACHMENT_BLEND_BIT`.
    const DRAWN_ON: u32 = 0x180;
    let base = match format.0 {
        4 | 50 | 58 => 0x1_dc01,
        97 => 0x1_dc07,
        _ => 0x1_dc03,
    };
    if modifier == LINEAR { base } else { base | DRAWN_ON }
}

/// Whether `family` stands for a queue outside this instance.
pub(crate) const fn is_outside(family: u32) -> bool {
    family == ApiConstants::QUEUE_FAMILY_EXTERNAL.0 || family == ApiConstants::QUEUE_FAMILY_FOREIGN.0
}

const fn nanos(least: u64, most: u64) -> Window {
    Window::new(Duration::from_nanos(least), Duration::from_nanos(most))
}

/// How long a submission takes to reach the queue's head.
pub(crate) const QUEUE: Window = nanos(2_000, 20_000);
/// How long one piece of a copy takes, or a signal.
pub(crate) const COPY: Window = nanos(100, 2_000);
/// How long the kernel lets a queue hang before it takes the device away.
pub(crate) const HANG: Duration = Duration::from_secs(10);
