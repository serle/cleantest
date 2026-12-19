//! What a command buffer records, checked as it is recorded.

use core::ops::Range;
use std::{collections::BTreeMap, sync::Arc};

use cleantest_sim::device::Outbox;
use devlib_vulkan::abi::{VkBufferUsageFlags, VkImageLayout, VkImageUsageFlags};

use super::{Buffer, Gpu, Held, Image, misuse};

/// A command pool.
#[derive(Debug)]
pub(crate) struct Pool {
    pub(crate) device: u64,
    pub(crate) family: u32,
    /// Its command buffers may be begun again one by one.
    pub(crate) resets: bool,
}

impl Held for Pool {
    const WHAT: &'static str = "VkCommandPool";
    fn device(&self) -> u64 {
        self.device
    }
    fn of(gpu: &mut Gpu) -> &mut BTreeMap<u64, Self> {
        &mut gpu.pools
    }
}

/// How far a command buffer is. Whether it is pending is counted beside it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Recording {
    Initial,
    Begun,
    Ended,
    /// What it names was destroyed, or it was for one submission and had it.
    Spent,
}

/// A command buffer.
#[derive(Debug)]
pub(crate) struct CommandBuffer {
    pub(crate) device: u64,
    pub(crate) pool: u64,
    pub(crate) is: Recording,
    /// It may be submitted once for each time it is recorded.
    pub(crate) once: bool,
    /// It may be submitted again before an earlier submission of it has ended.
    pub(crate) many: bool,
    /// The submissions of it that have not ended.
    pub(crate) pending: u32,
    pub(crate) steps: Vec<Arc<Step>>,
}

/// The two sides of a copy of texels: into the image, or out of it.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Between {
    pub(crate) into: bool,
    pub(crate) buffer: u64,
    pub(crate) image: u64,
    /// The layout the program says the image is in.
    pub(crate) layout: VkImageLayout,
}

/// A part of an image, and the texels of it packed in a buffer.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ImageRegion {
    /// Where the first texel lies in the buffer, and the bytes from a row to the next.
    pub(crate) offset: u64,
    pub(crate) pitch: u64,
    pub(crate) x: u32,
    pub(crate) y: u32,
    pub(crate) width: u32,
    pub(crate) height: u32,
}

/// One recorded command, or one region of it.
#[derive(Clone, Debug)]
pub(crate) enum Step {
    Fill { buffer: u64, range: Range<u64>, word: u32 },
    Copy { from: (u64, u64), to: (u64, u64), len: u64 },
    ToImage { buffer: u64, image: u64, layout: VkImageLayout, region: ImageRegion },
    FromImage { image: u64, layout: VkImageLayout, buffer: u64, region: ImageRegion },
    Barrier(Barrier),
}

impl Step {
    /// Whether it names the buffer or image `id`.
    pub(crate) fn names(&self, id: u64) -> bool {
        match self {
            Self::Fill { buffer, .. } => *buffer == id,
            Self::Copy { from, to, .. } => from.0 == id || to.0 == id,
            Self::ToImage { buffer, image, .. } | Self::FromImage { buffer, image, .. } => *buffer == id || *image == id,
            Self::Barrier(b) => b.buffers.iter().any(|b| b.buffer == id) || b.images.iter().any(|i| i.image == id),
        }
    }
}

/// Whose a resource is once a barrier has passed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Whose {
    /// It stays with the queue that has it.
    Same,
    /// Released to a queue outside this instance.
    Outside,
    /// Acquired back from one.
    Back,
}

/// A barrier on a part of a buffer.
#[derive(Clone, Debug)]
pub(crate) struct Transfer {
    pub(crate) buffer: u64,
    pub(crate) range: Range<u64>,
    pub(crate) whose: Whose,
}

/// A barrier on an image.
#[derive(Clone, Debug)]
pub(crate) struct Change {
    pub(crate) image: u64,
    pub(crate) whose: Whose,
    pub(crate) from: VkImageLayout,
    pub(crate) to: VkImageLayout,
}

/// One `vkCmdPipelineBarrier2`.
#[derive(Clone, Debug, Default)]
pub(crate) struct Barrier {
    /// The copies recorded after it wait for those before it.
    pub(crate) orders: bool,
    pub(crate) buffers: Vec<Transfer>,
    pub(crate) images: Vec<Change>,
}

/// Which way a command goes through a buffer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Way {
    Read,
    Write,
}

impl Gpu {
    /// The command buffer's device, where it is being recorded.
    fn recorded(&self, id: u64, call: &str, out: &mut Outbox<'_, Self>) -> Option<u64> {
        let buffer = self.commands.get(&id)?;
        if buffer.is != Recording::Begun {
            misuse(out, &format!("{call}-commandBuffer-recording"), format!("{call}: command buffer {id:#x} is not being recorded"));
            return None;
        }
        Some(buffer.device)
    }

    fn add(&mut self, id: u64, step: Step) {
        if let Some(buffer) = self.commands.get_mut(&id) {
            buffer.steps.push(Arc::new(step));
        }
    }

    /// Whether a transfer may use buffer `id` as `way` says.
    fn usable(&mut self, device: u64, id: u64, way: Way, call: &str, out: &mut Outbox<'_, Self>) -> Option<u64> {
        let Buffer { size, usage, bound, .. } = self.get::<Buffer>(device, id, call, out)?;
        let (size, usage, bound) = (*size, *usage, bound.is_some());
        let (bit, what) = match way {
            Way::Read => (VkBufferUsageFlags::TRANSFER_SRC_BIT.0, "TRANSFER_SRC"),
            Way::Write => (VkBufferUsageFlags::TRANSFER_DST_BIT.0, "TRANSFER_DST"),
        };
        if usage & bit == 0 {
            let rule = match (call, way) {
                ("vkCmdFillBuffer", _) => "vkCmdFillBuffer-dstBuffer-00029",
                ("vkCmdCopyBuffer", Way::Read) => "vkCmdCopyBuffer-srcBuffer-00118",
                ("vkCmdCopyBuffer", Way::Write) => "vkCmdCopyBuffer-dstBuffer-00120",
                ("vkCmdCopyBufferToImage", _) => "vkCmdCopyBufferToImage-srcBuffer-00174",
                _ => "vkCmdCopyImageToBuffer-dstBuffer-00191",
            };
            misuse(out, rule, format!("{call}: buffer {id:#x} was not made with {what}"));
        }
        if !bound {
            let rule = match (call, way) {
                ("vkCmdFillBuffer", _) => "vkCmdFillBuffer-dstBuffer-00031",
                ("vkCmdCopyBuffer", Way::Read) => "vkCmdCopyBuffer-srcBuffer-00119",
                ("vkCmdCopyBuffer", Way::Write) => "vkCmdCopyBuffer-dstBuffer-00121",
                ("vkCmdCopyBufferToImage", _) => "vkCmdCopyBufferToImage-srcBuffer-00176",
                _ => "vkCmdCopyImageToBuffer-dstBuffer-00192",
            };
            misuse(out, rule, format!("{call}: buffer {id:#x} is bound to no memory"));
        }
        (bound && usage & bit != 0).then_some(size)
    }

    /// Records a fill. `None` as `size` is the rest of the buffer.
    pub(crate) fn record_fill(&mut self, id: u64, buffer: u64, offset: u64, size: Option<u64>, word: u32, out: &mut Outbox<'_, Self>) {
        let call = "vkCmdFillBuffer";
        let Some(device) = self.recorded(id, call, out) else { return };
        let Some(whole) = self.usable(device, buffer, Way::Write, call, out) else { return };
        let left = whole.saturating_sub(offset);
        let len = size.unwrap_or(left & !3);
        let breaks = [
            (offset >= whole, "vkCmdFillBuffer-dstOffset-00024", "begins past the end"),
            (!offset.is_multiple_of(4), "vkCmdFillBuffer-dstOffset-00025", "begins at an offset that is no multiple of 4"),
            (size == Some(0), "vkCmdFillBuffer-size-00026", "is empty"),
            (len > left, "vkCmdFillBuffer-size-00027", "ends past the end"),
            (!len.is_multiple_of(4), "vkCmdFillBuffer-size-00028", "has a size that is no multiple of 4"),
        ];
        if broken(&breaks, &format!("{call}: the fill of buffer {buffer:#x}"), out) {
            return;
        }
        let range = offset..offset + len;
        self.add(id, Step::Fill { buffer, range, word });
    }

    /// Records a copy between two buffers: each region's offsets and its length.
    pub(crate) fn record_copy(&mut self, id: u64, from: u64, to: u64, regions: &[(u64, u64, u64)], out: &mut Outbox<'_, Self>) {
        let call = "vkCmdCopyBuffer";
        let Some(device) = self.recorded(id, call, out) else { return };
        let Some(source) = self.usable(device, from, Way::Read, call, out) else { return };
        let Some(target) = self.usable(device, to, Way::Write, call, out) else { return };
        let apart = |a: u64, b: u64, len: u64| a.saturating_add(len) <= b || b.saturating_add(len) <= a;
        for &(a, b, len) in regions {
            let breaks = [
                (a >= source, "vkCmdCopyBuffer-srcOffset-00113", "begins past the end of its source"),
                (b >= target, "vkCmdCopyBuffer-dstOffset-00114", "begins past the end of its target"),
                (len > source.saturating_sub(a), "vkCmdCopyBuffer-size-00115", "ends past the end of its source"),
                (len > target.saturating_sub(b), "vkCmdCopyBuffer-size-00116", "ends past the end of its target"),
                (len == 0, "VkBufferCopy-size-01988", "is empty"),
                (from == to && !apart(a, b, len), "vkCmdCopyBuffer-pRegions-00117", "overlaps itself"),
            ];
            if !broken(&breaks, &format!("{call}: a region from buffer {from:#x} to {to:#x}"), out) {
                let step = Step::Copy { from: (from, a), to: (to, b), len };
                self.add(id, step);
            }
        }
    }

    /// Records the copies of some regions between an image and a buffer.
    pub(crate) fn record_image_copy(&mut self, id: u64, between: Between, regions: &[ImageRegion], out: &mut Outbox<'_, Self>) {
        let Between { into, buffer, image, layout } = between;
        let call = if into { "vkCmdCopyBufferToImage" } else { "vkCmdCopyImageToBuffer" };
        let way = if into { Way::Read } else { Way::Write };
        let Some(device) = self.recorded(id, call, out) else { return };
        let Some(room) = self.usable(device, buffer, way, call, out) else { return };
        let Some(i) = self.get::<Image>(device, image, call, out) else { return };
        let (width, height, texel, usage, bound) = (i.width, i.height, i.places.texel, i.usage, i.bound.is_some());
        let (needed, fit) = if into {
            (VkImageUsageFlags::TRANSFER_DST_BIT.0, [VkImageLayout::TRANSFER_DST_OPTIMAL, VkImageLayout::GENERAL])
        } else {
            (VkImageUsageFlags::TRANSFER_SRC_BIT.0, [VkImageLayout::TRANSFER_SRC_OPTIMAL, VkImageLayout::GENERAL])
        };
        let rules = if into { &TO_IMAGE } else { &FROM_IMAGE };
        let breaks = [
            (usage & needed == 0, rules.usage, "was not made for it"),
            (!bound, rules.unbound, "is bound to no memory"),
            (!fit.contains(&layout), rules.layout, "is said to be in a layout no transfer takes"),
        ];
        if broken(&breaks, &format!("{call}: image {image:#x}"), out) {
            return;
        }
        for region in regions {
            let row = u64::from(region.width) * texel;
            let rows = region.pitch.saturating_mul(u64::from(region.height.saturating_sub(1)));
            let end = region.offset.saturating_add(rows).saturating_add(row);
            let past = |from: u32, len: u32, most: u32| from.checked_add(len).is_none_or(|end| end > most);
            let breaks = [
                (region.width == 0, "VkBufferImageCopy-imageExtent-06659", "is empty"),
                (region.height == 0, "VkBufferImageCopy-imageExtent-06660", "is empty"),
                (past(region.x, region.width, width), rules.across, "lies past the image's width"),
                (past(region.y, region.height, height), rules.down, "lies past the image's height"),
                (row > region.pitch, "VkBufferImageCopy-bufferRowLength-09101", "has rows longer than the buffer's"),
                (end > room, rules.room, "does not fit in the buffer"),
                (!region.offset.is_multiple_of(texel), rules.aligned, "begins at an offset that is no multiple of a texel"),
            ];
            if broken(&breaks, &format!("{call}: a region of image {image:#x}"), out) {
                continue;
            }
            let region = *region;
            let step = if into {
                Step::ToImage { buffer, image, layout, region }
            } else {
                Step::FromImage { image, layout, buffer, region }
            };
            self.add(id, step);
        }
    }

    /// Records a barrier.
    pub(crate) fn record_barrier(&mut self, id: u64, mut barrier: Barrier, out: &mut Outbox<'_, Self>) {
        let call = "vkCmdPipelineBarrier2";
        let Some(device) = self.recorded(id, call, out) else { return };
        for transfer in &mut barrier.buffers {
            let Some(b) = self.get::<Buffer>(device, transfer.buffer, call, out) else { return };
            let (size, exclusive) = (b.size, b.exclusive);
            let Range { start, end } = transfer.range;
            let breaks = [
                (start >= size, "VkBufferMemoryBarrier2-offset-01187", "begins past the end"),
                (end != u64::MAX && end <= start, "VkBufferMemoryBarrier2-size-01188", "is empty"),
                (end != u64::MAX && end > size, "VkBufferMemoryBarrier2-size-01189", "ends past the end"),
            ];
            if broken(&breaks, &format!("{call}: the barrier of buffer {:#x}", transfer.buffer), out) {
                return;
            }
            transfer.range.end = end.min(size);
            if !exclusive {
                // Every family has it at once: there is nothing to release.
                transfer.whose = Whose::Same;
            }
        }
        for change in &mut barrier.images {
            let Some(i) = self.get::<Image>(device, change.image, call, out) else { return };
            let (usage, exclusive) = (i.usage, i.exclusive);
            let needs = |layout, bit| (change.from == layout || change.to == layout) && change.from != change.to && usage & bit == 0;
            let breaks = [
                (
                    change.from != change.to && change.to == VkImageLayout::UNDEFINED,
                    "VkImageMemoryBarrier2-newLayout-01198",
                    "goes to no layout",
                ),
                (
                    needs(VkImageLayout::TRANSFER_SRC_OPTIMAL, VkImageUsageFlags::TRANSFER_SRC_BIT.0),
                    "VkImageMemoryBarrier2-oldLayout-01212",
                    "names the layout of a transfer's source, which the image was not made for",
                ),
                (
                    needs(VkImageLayout::TRANSFER_DST_OPTIMAL, VkImageUsageFlags::TRANSFER_DST_BIT.0),
                    "VkImageMemoryBarrier2-oldLayout-01213",
                    "names the layout of a transfer's target, which the image was not made for",
                ),
            ];
            if broken(&breaks, &format!("{call}: the barrier of image {:#x}", change.image), out) {
                return;
            }
            if !exclusive {
                change.whose = Whose::Same;
            }
        }
        self.add(id, Step::Barrier(barrier));
    }

    /// Makes every command buffer that names `id` unfit to be submitted: `id` was destroyed.
    pub(crate) fn invalidate(&mut self, id: u64) {
        for buffer in self.commands.values_mut().filter(|c| c.steps.iter().any(|s| s.names(id))) {
            buffer.is = Recording::Spent;
        }
    }
}

/// Tells of every rule that is broken; `true` where one is.
fn broken(rules: &[(bool, &str, &str)], what: &str, out: &mut Outbox<'_, Gpu>) -> bool {
    let mut any = false;
    for (_, rule, why) in rules.iter().filter(|(broken, ..)| *broken) {
        any = true;
        misuse(out, rule, format!("{what} {why}"));
    }
    any
}

/// The rules of the two copies between a buffer and an image, which are the same ones under other
/// numbers.
struct ImageRules {
    usage: &'static str,
    unbound: &'static str,
    layout: &'static str,
    across: &'static str,
    down: &'static str,
    room: &'static str,
    aligned: &'static str,
}

const TO_IMAGE: ImageRules = ImageRules {
    usage: "vkCmdCopyBufferToImage-dstImage-00177",
    unbound: "vkCmdCopyBufferToImage-dstImage-07966",
    layout: "vkCmdCopyBufferToImage-dstImageLayout-01396",
    across: "vkCmdCopyBufferToImage-imageSubresource-07971",
    down: "vkCmdCopyBufferToImage-imageSubresource-07972",
    room: "vkCmdCopyBufferToImage-pRegions-00171",
    aligned: "vkCmdCopyBufferToImage-dstImage-07975",
};

const FROM_IMAGE: ImageRules = ImageRules {
    usage: "vkCmdCopyImageToBuffer-srcImage-00186",
    unbound: "vkCmdCopyImageToBuffer-srcImage-07966",
    layout: "vkCmdCopyImageToBuffer-srcImageLayout-01397",
    across: "vkCmdCopyImageToBuffer-imageSubresource-07971",
    down: "vkCmdCopyImageToBuffer-imageSubresource-07972",
    room: "vkCmdCopyImageToBuffer-pRegions-00183",
    aligned: "vkCmdCopyImageToBuffer-srcImage-07975",
};
