//! What the cases bind beside the driver crate's own types: what creates an instance, and what
//! records and submits.

use devlib_vulkan::{Bound, abi::VkDevice};

/// What creates an instance.
#[devlib::table(library = devlib_vulkan::Vulkan)]
pub(crate) struct Setup {
    vkCreateInstance: _,
}

/// What a device records, submits and waits with.
#[devlib::table(library = devlib_vulkan::Vulkan, per_handle(handle = VkDevice))]
pub(crate) struct Record {
    vkDeviceWaitIdle: _,
    vkCreateBuffer: _,
    vkDestroyBuffer: _,
    vkBindBufferMemory2: _,
    vkCreateCommandPool: _,
    vkDestroyCommandPool: _,
    vkAllocateCommandBuffers: _,
    vkFreeCommandBuffers: _,
    vkBeginCommandBuffer: _,
    vkEndCommandBuffer: _,
    vkCmdPipelineBarrier2: _,
    vkCmdFillBuffer: _,
    vkCmdCopyBuffer: _,
    vkCmdCopyBufferToImage: _,
    vkCmdCopyImageToBuffer: _,
    vkQueueSubmit2: _,
    vkQueueWaitIdle: _,
    vkCreateFence: _,
    vkDestroyFence: _,
    vkWaitForFences: _,
    vkGetFenceStatus: _,
    vkResetFences: _,
    vkGetFenceFdKHR: Option<_>,
}

/// A device's own functions.
pub(crate) type Rows<W> = Bound<W, Record>;
