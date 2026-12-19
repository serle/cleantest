//! Command pools, command buffers, and what is recorded in them.

use cleantest_sim::{
    device::{Card, Outbox},
    provider::{Provider, fake},
};
use devlib_vulkan as vk;
use devlib_vulkan::abi::{
    ApiConstants, VK_WHOLE_SIZE, VkAllocationCallbacks, VkBuffer, VkBufferCopy, VkBufferImageCopy, VkBufferMemoryBarrier2, VkCommandBuffer, VkCommandBufferAllocateInfo, VkCommandBufferBeginInfo,
    VkCommandBufferLevel, VkCommandBufferUsageFlags, VkCommandPool, VkCommandPoolCreateFlags, VkCommandPoolCreateInfo, VkDependencyInfo, VkDevice, VkDeviceSize, VkImage, VkImageAspectFlags,
    VkImageLayout, VkImageMemoryBarrier2, VkMemoryBarrier2, VkPipelineStageFlags2, VkResult, VkStructureType,
};

use super::{Kind, Library, OK, Refused, UNKNOWN, extensions, handle, id, number, on_card, on_device, place, put};
use crate::{
    chain::{Chain, array, structure},
    gpu::{Barrier, Between, Change, CommandBuffer, Gpu, Image, ImageRegion, Pool, Recording, Transfer, Whose, misuse, transfers},
    model::{self, FOREIGN},
};

#[fake(entry = vk::vkCreateCommandPool, on = device)]
pub(super) unsafe extern "C" fn vkCreateCommandPool(
    e: &Provider<'_>,
    device: VkDevice,
    pCreateInfo: *const VkCommandPoolCreateInfo,
    _pAllocator: *const VkAllocationCallbacks,
    pCommandPool: *mut VkCommandPool,
) -> Result<VkResult, Refused> {
    let call = "vkCreateCommandPool";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    // SAFETY: the caller's structure.
    let info = unsafe { structure(e, call, pCreateInfo, VkStructureType::COMMAND_POOL_CREATE_INFO) }.ok_or(UNKNOWN)?;
    let has = e.card(card, |gpu, out| {
        let has = gpu.device(owner).is_some_and(|d| d.queues.contains_key(&(info.queueFamilyIndex, 0)));
        if !has {
            let why = format!("{call}: the device was made without queue family {}", info.queueFamilyIndex);
            misuse(out, "vkCreateCommandPool-queueFamilyIndex-01937", why);
        }
        has
    });
    if !has {
        return Err(UNKNOWN);
    }
    let pool = Pool {
        device: owner,
        family: info.queueFamilyIndex,
        resets: info.flags.contains(VkCommandPoolCreateFlags::RESET_COMMAND_BUFFER_BIT),
    };
    let id = number(e);
    e.card(card, |gpu, _| gpu.pools.insert(id, pool));
    // SAFETY: the caller's place for the handle.
    unsafe { put(pCommandPool, handle(id)) }
}

/// Forgets command buffers, which must not be pending.
fn forget(e: &Provider<'_>, card: Card<Gpu>, gone: &[u64], rule: &str, call: &str) {
    e.card(card, |gpu, out| {
        for id in gone {
            if gpu.commands.remove(id).is_some_and(|c| c.pending > 0) {
                misuse(out, rule, format!("{call}: command buffer {id:#x} is still pending"));
            }
        }
    });
    e.state(|l: &mut Library| l.places.retain(|at, _| !gone.contains(at)));
}

#[fake(entry = vk::vkDestroyCommandPool, on = commandPool)]
pub(super) extern "C" fn vkDestroyCommandPool(e: &Provider<'_>, device: VkDevice, commandPool: VkCommandPool, _pAllocator: *const VkAllocationCallbacks) {
    let call = "vkDestroyCommandPool";
    let Some((owner, card)) = on_device(e, device, call) else { return };
    if commandPool.is_null() {
        return;
    }
    let pool = id(commandPool);
    let gone = e.card(card, |gpu, out| {
        gpu.get::<Pool>(owner, pool, call, out)?;
        gpu.pools.remove(&pool);
        Some(gpu.commands.iter().filter(|(_, c)| c.pool == pool).map(|(id, _)| *id).collect::<Vec<u64>>())
    });
    forget(e, card, &gone.unwrap_or_default(), "vkDestroyCommandPool-commandPool-00041", call);
}

#[fake(entry = vk::vkAllocateCommandBuffers, on = device, refused = no_buffers)]
pub(super) unsafe extern "C" fn vkAllocateCommandBuffers(
    e: &Provider<'_>,
    device: VkDevice,
    pAllocateInfo: *const VkCommandBufferAllocateInfo,
    pCommandBuffers: *mut VkCommandBuffer,
) -> Result<VkResult, Refused> {
    let call = "vkAllocateCommandBuffers";
    let (owner, card) = on_device(e, device, call).ok_or(UNKNOWN)?;
    // SAFETY: the caller's structure.
    let info = unsafe { structure(e, call, pAllocateInfo, VkStructureType::COMMAND_BUFFER_ALLOCATE_INFO) }.ok_or(UNKNOWN)?;
    if info.level != VkCommandBufferLevel::PRIMARY {
        e.fail(format!("{call}: the simulated driver has no secondary command buffers"));
        return Err(UNKNOWN);
    }
    let pool = id(info.commandPool);
    e.card(card, |gpu, out| gpu.get::<Pool>(owner, pool, call, out).map(|_| ())).ok_or(UNKNOWN)?;
    for i in 0..info.commandBufferCount as usize {
        let id = number(e);
        let buffer = CommandBuffer {
            device: owner,
            pool,
            is: Recording::Initial,
            once: false,
            many: false,
            pending: 0,
            steps: Vec::new(),
        };
        e.card(card, |gpu, _| gpu.commands.insert(id, buffer));
        place(e, id, Kind::CommandBuffer, Some(card), owner);
        // SAFETY: the caller's array of `commandBufferCount` handles.
        unsafe { put(pCommandBuffers.wrapping_add(i), handle(id)) }?;
    }
    Ok(OK)
}

/// A refused call leaves null handles.
///
/// # Safety
///
/// The arguments are those of a call: a live structure, and room for as many handles as it asks for.
unsafe fn no_buffers(_: VkDevice, pAllocateInfo: *const VkCommandBufferAllocateInfo, pCommandBuffers: *mut VkCommandBuffer) {
    if pAllocateInfo.is_null() {
        return;
    }
    // SAFETY: the caller's structure.
    let count = unsafe { pAllocateInfo.read() }.commandBufferCount;
    for i in 0..count as usize {
        // SAFETY: the caller's array of `commandBufferCount` handles.
        let _ = unsafe { put(pCommandBuffers.wrapping_add(i), core::ptr::null_mut()) };
    }
}

#[fake(entry = vk::vkFreeCommandBuffers, on = commandPool)]
pub(super) unsafe extern "C" fn vkFreeCommandBuffers(e: &Provider<'_>, device: VkDevice, commandPool: VkCommandPool, commandBufferCount: u32, pCommandBuffers: *const VkCommandBuffer) {
    let call = "vkFreeCommandBuffers";
    let Some((owner, card)) = on_device(e, device, call) else { return };
    // SAFETY: the caller's array of `commandBufferCount` handles.
    let gone: Vec<u64> = unsafe { array(pCommandBuffers, commandBufferCount) }.into_iter().map(id).filter(|id| *id != 0).collect();
    let pool = id(commandPool);
    e.card(card, |gpu, out| {
        for id in &gone {
            if gpu.commands.get(id).is_none_or(|c| c.device != owner || c.pool != pool) {
                out.fail(format!("{call} was given {id:#x}, which is no live VkCommandBuffer of the pool"));
            }
        }
    });
    forget(e, card, &gone, "vkFreeCommandBuffers-pCommandBuffers-00047", call);
}

/// Tells the card of a command buffer something, on the thread that records it.
fn recording(e: &Provider<'_>, commandBuffer: VkCommandBuffer, call: &str, f: impl FnOnce(&mut Gpu, u64, u64, &mut Outbox<'_, Gpu>)) -> Option<()> {
    let (id, card, device) = on_card(e, commandBuffer, Kind::CommandBuffer, call)?;
    e.card(card, |gpu, out| f(gpu, id, device, out));
    Some(())
}

#[fake(entry = vk::vkBeginCommandBuffer, on = commandBuffer)]
pub(super) unsafe extern "C" fn vkBeginCommandBuffer(e: &Provider<'_>, commandBuffer: VkCommandBuffer, pBeginInfo: *const VkCommandBufferBeginInfo) -> Result<VkResult, Refused> {
    let call = "vkBeginCommandBuffer";
    // SAFETY: the caller's structure.
    let info = unsafe { structure(e, call, pBeginInfo, VkStructureType::COMMAND_BUFFER_BEGIN_INFO) }.ok_or(UNKNOWN)?;
    let begin = |gpu: &mut Gpu, id: u64, _: u64, out: &mut Outbox<'_, Gpu>| {
        let Some(c) = gpu.commands.get_mut(&id) else { return };
        let resets = gpu.pools.get(&c.pool).is_some_and(|p| p.resets);
        if c.is == Recording::Begun || c.pending > 0 {
            let why = format!("{call}: command buffer {id:#x} is being recorded, or still pending");
            misuse(out, "vkBeginCommandBuffer-commandBuffer-00049", why);
        }
        if c.is != Recording::Initial && !resets {
            let why = format!("{call}: command buffer {id:#x} was recorded before, and its pool has no RESET_COMMAND_BUFFER");
            misuse(out, "vkBeginCommandBuffer-commandBuffer-00050", why);
        }
        c.is = Recording::Begun;
        c.once = info.flags.contains(VkCommandBufferUsageFlags::ONE_TIME_SUBMIT_BIT);
        c.many = info.flags.contains(VkCommandBufferUsageFlags::SIMULTANEOUS_USE_BIT);
        c.steps.clear();
    };
    recording(e, commandBuffer, call, begin).map(|()| OK).ok_or(UNKNOWN)
}

#[fake(entry = vk::vkEndCommandBuffer, on = commandBuffer)]
pub(super) extern "C" fn vkEndCommandBuffer(e: &Provider<'_>, commandBuffer: VkCommandBuffer) -> Result<VkResult, Refused> {
    let call = "vkEndCommandBuffer";
    let end = |gpu: &mut Gpu, id: u64, _: u64, out: &mut Outbox<'_, Gpu>| {
        let Some(c) = gpu.commands.get_mut(&id) else { return };
        if c.is == Recording::Begun {
            c.is = Recording::Ended;
        } else {
            let why = format!("{call}: command buffer {id:#x} is not being recorded");
            misuse(out, "vkEndCommandBuffer-commandBuffer-00059", why);
        }
    };
    recording(e, commandBuffer, call, end).map(|()| OK).ok_or(UNKNOWN)
}

#[fake(entry = vk::vkCmdFillBuffer, on = commandBuffer)]
pub(super) extern "C" fn vkCmdFillBuffer(e: &Provider<'_>, commandBuffer: VkCommandBuffer, dstBuffer: VkBuffer, dstOffset: VkDeviceSize, size: VkDeviceSize, data: u32) {
    let size = (size != VK_WHOLE_SIZE).then_some(size);
    recording(e, commandBuffer, "vkCmdFillBuffer", |gpu, c, _, out| {
        gpu.record_fill(c, id(dstBuffer), dstOffset, size, data, out);
    });
}

#[fake(entry = vk::vkCmdCopyBuffer, on = commandBuffer)]
pub(super) unsafe extern "C" fn vkCmdCopyBuffer(e: &Provider<'_>, commandBuffer: VkCommandBuffer, srcBuffer: VkBuffer, dstBuffer: VkBuffer, regionCount: u32, pRegions: *const VkBufferCopy) {
    // SAFETY: the caller's array of `regionCount` regions.
    let regions: Vec<_> = unsafe { array(pRegions, regionCount) }.into_iter().map(|r| (r.srcOffset, r.dstOffset, r.size)).collect();
    recording(e, commandBuffer, "vkCmdCopyBuffer", |gpu, c, _, out| {
        gpu.record_copy(c, id(srcBuffer), id(dstBuffer), &regions, out);
    });
}

/// The regions of a copy between a buffer and an image, whose texels take `texel` bytes. One that
/// names another aspect, level or layer than the image has fails the test.
fn regions(list: &[VkBufferImageCopy], texel: u64, call: &str, out: &mut Outbox<'_, Gpu>) -> Vec<ImageRegion> {
    let mut regions = Vec::new();
    for r in list {
        let part = r.imageSubresource;
        let flat = part.aspectMask == VkImageAspectFlags::COLOR_BIT && part.mipLevel == 0 && part.baseArrayLayer == 0 && part.layerCount == 1;
        let place = (u32::try_from(r.imageOffset.x), u32::try_from(r.imageOffset.y));
        let (Ok(x), Ok(y), true) = (place.0, place.1, flat && r.imageOffset.z == 0 && r.imageExtent.depth == 1) else {
            out.fail(format!("{call}: a region names a part that an image of one level and one layer does not have"));
            continue;
        };
        let row = if r.bufferRowLength == 0 { r.imageExtent.width } else { r.bufferRowLength };
        regions.push(ImageRegion {
            offset: r.bufferOffset,
            pitch: u64::from(row) * texel,
            x,
            y,
            width: r.imageExtent.width,
            height: r.imageExtent.height,
        });
    }
    regions
}

#[fake(entry = vk::vkCmdCopyBufferToImage, on = commandBuffer)]
pub(super) unsafe extern "C" fn vkCmdCopyBufferToImage(
    e: &Provider<'_>,
    commandBuffer: VkCommandBuffer,
    srcBuffer: VkBuffer,
    dstImage: VkImage,
    dstImageLayout: VkImageLayout,
    regionCount: u32,
    pRegions: *const VkBufferImageCopy,
) {
    // SAFETY: the caller's array of `regionCount` regions.
    let list = unsafe { array(pRegions, regionCount) };
    let between = Between {
        into: true,
        buffer: id(srcBuffer),
        image: id(dstImage),
        layout: dstImageLayout,
    };
    copy_image(e, commandBuffer, between, &list);
}

#[fake(entry = vk::vkCmdCopyImageToBuffer, on = commandBuffer)]
pub(super) unsafe extern "C" fn vkCmdCopyImageToBuffer(
    e: &Provider<'_>,
    commandBuffer: VkCommandBuffer,
    srcImage: VkImage,
    srcImageLayout: VkImageLayout,
    dstBuffer: VkBuffer,
    regionCount: u32,
    pRegions: *const VkBufferImageCopy,
) {
    // SAFETY: the caller's array of `regionCount` regions.
    let list = unsafe { array(pRegions, regionCount) };
    let between = Between {
        into: false,
        buffer: id(dstBuffer),
        image: id(srcImage),
        layout: srcImageLayout,
    };
    copy_image(e, commandBuffer, between, &list);
}

fn copy_image(e: &Provider<'_>, commandBuffer: VkCommandBuffer, between: Between, list: &[VkBufferImageCopy]) {
    let call = if between.into { "vkCmdCopyBufferToImage" } else { "vkCmdCopyImageToBuffer" };
    recording(e, commandBuffer, call, |gpu, c, device, out| {
        let Some(texel) = gpu.get::<Image>(device, between.image, call, out).map(|i| i.places.texel) else {
            return;
        };
        let regions = regions(list, texel, call, out);
        gpu.record_image_copy(c, between, &regions, out);
    });
}

/// Whose a resource is once a barrier between two queue families has passed.
fn whose(from: u32, to: u32) -> Whose {
    match (model::is_outside(from), model::is_outside(to)) {
        (false, true) => Whose::Outside,
        (true, false) => Whose::Back,
        _ => Whose::Same,
    }
}

#[fake(entry = vk::vkCmdPipelineBarrier2, on = commandBuffer)]
pub(super) unsafe extern "C" fn vkCmdPipelineBarrier2(e: &Provider<'_>, commandBuffer: VkCommandBuffer, pDependencyInfo: *const VkDependencyInfo) {
    let call = "vkCmdPipelineBarrier2";
    // SAFETY: the caller's structure.
    let Some(info) = (unsafe { structure(e, call, pDependencyInfo, VkStructureType::DEPENDENCY_INFO) }) else {
        return;
    };
    // SAFETY: the arrays the structure gives, with their counts.
    let memory: Vec<VkMemoryBarrier2> = unsafe { array(info.pMemoryBarriers, info.memoryBarrierCount) };
    // SAFETY: as above.
    let buffers: Vec<VkBufferMemoryBarrier2> = unsafe { array(info.pBufferMemoryBarriers, info.bufferMemoryBarrierCount) };
    // SAFETY: as above.
    let images: Vec<VkImageMemoryBarrier2> = unsafe { array(info.pImageMemoryBarriers, info.imageMemoryBarrierCount) };
    // SAFETY: the chain of the structure.
    unsafe { Chain::read(e, call, info.pNext, &[]) };

    // A barrier orders the copies on its two sides where both its scopes have them, and where a
    // change of its own lies between.
    let holds = |from: VkPipelineStageFlags2, to: VkPipelineStageFlags2, changes: bool| transfers(from) && (transfers(to) || changes);
    let moves = |from: u32, to: u32| whose(from, to) != Whose::Same;
    let orders = memory.iter().any(|b| holds(b.srcStageMask, b.dstStageMask, false))
        || buffers.iter().any(|b| holds(b.srcStageMask, b.dstStageMask, moves(b.srcQueueFamilyIndex, b.dstQueueFamilyIndex)))
        || images.iter().any(|b| holds(b.srcStageMask, b.dstStageMask, true));

    // The rule a barrier breaks that names the foreign family on a device made without it.
    let foreign = |from: u32, to: u32, rules: [&'static str; 2]| {
        [from, to]
            .into_iter()
            .zip(rules)
            .filter(|(family, _)| *family == ApiConstants::QUEUE_FAMILY_FOREIGN.0)
            .map(|(_, rule)| rule)
    };
    let of_buffers = ["VkBufferMemoryBarrier2-srcQueueFamilyIndex-09099", "VkBufferMemoryBarrier2-dstQueueFamilyIndex-09100"];
    let of_images = ["VkImageMemoryBarrier2-srcQueueFamilyIndex-09121", "VkImageMemoryBarrier2-dstQueueFamilyIndex-09122"];
    let named: Vec<&str> = buffers
        .iter()
        .flat_map(|b| foreign(b.srcQueueFamilyIndex, b.dstQueueFamilyIndex, of_buffers))
        .chain(images.iter().flat_map(|b| foreign(b.srcQueueFamilyIndex, b.dstQueueFamilyIndex, of_images)))
        .collect();

    let barrier = Barrier {
        orders,
        buffers: buffers
            .iter()
            .map(|b| Transfer {
                buffer: id(b.buffer),
                range: b.offset..if b.size == VK_WHOLE_SIZE { u64::MAX } else { b.offset.saturating_add(b.size) },
                whose: whose(b.srcQueueFamilyIndex, b.dstQueueFamilyIndex),
            })
            .collect(),
        images: images
            .iter()
            .map(|b| Change {
                image: id(b.image),
                whose: whose(b.srcQueueFamilyIndex, b.dstQueueFamilyIndex),
                from: b.oldLayout,
                to: b.newLayout,
            })
            .collect(),
    };
    recording(e, commandBuffer, call, |gpu, c, device, out| {
        for rule in named.into_iter().filter(|_| extensions(device) & FOREIGN == 0) {
            let why = format!("{call}: a barrier names the foreign queue family, and the device was made without its extension");
            misuse(out, rule, why);
        }
        gpu.record_barrier(c, barrier, out);
    });
}
