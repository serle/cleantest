//! The allocations, and the buffers bound to them.

use core::ops::Range;
use std::collections::BTreeMap;

use cleantest_sim::device::{Agent, DeviceMemory, Outbox, ProgramMemory};

use super::{Gpu, Held, Image, misuse};
use crate::model::{self, BUFFER_ALIGNMENT, TYPES};

/// Whose bytes an allocation is.
#[derive(Clone, Debug)]
pub(crate) enum Bytes {
    /// The card's, or host memory the driver made.
    Device(DeviceMemory),
    /// The program's own pages, imported by their address.
    Program(ProgramMemory),
}

impl Bytes {
    /// Reads as the GPU does.
    pub(crate) fn read(&self, at: usize, into: &mut [u8]) {
        match self {
            Self::Device(m) => m.by(Agent::Gpu).read_bytes(at, into),
            Self::Program(m) => m.read_bytes(at, into),
        }
    }
    /// Writes as the GPU does.
    pub(crate) fn write(&self, at: usize, from: &[u8]) {
        match self {
            Self::Device(m) => m.by(Agent::Gpu).write_bytes(at, from),
            Self::Program(m) => m.write_bytes(at, from),
        }
    }
}

/// An allocation.
#[derive(Debug)]
pub(crate) struct Memory {
    pub(crate) device: u64,
    pub(crate) bytes: Bytes,
    /// The size the program asked for.
    pub(crate) size: u64,
    /// The bytes it takes of its heap: none of an import.
    pub(crate) charge: u64,
    pub(crate) index: u32,
    /// The handle types it may be exported as.
    pub(crate) exports: u32,
    /// The handle type it was imported as, or 0.
    pub(crate) imported: u32,
    /// The image or buffer it was made for.
    pub(crate) dedicated: Option<u64>,
    pub(crate) mapped: bool,
    /// It was exported as a dma-buf, or imported from one: the bytes are others' too, and stay.
    pub(crate) lent: bool,
}

impl Held for Memory {
    const WHAT: &'static str = "VkDeviceMemory";
    fn device(&self) -> u64 {
        self.device
    }
    fn of(gpu: &mut Gpu) -> &mut BTreeMap<u64, Self> {
        &mut gpu.memories
    }
}

/// A buffer.
#[derive(Debug)]
pub(crate) struct Buffer {
    pub(crate) device: u64,
    pub(crate) size: u64,
    pub(crate) usage: u32,
    /// The handle types of the memory it may be bound to.
    pub(crate) external: u32,
    /// One queue family owns it at a time.
    pub(crate) exclusive: bool,
    pub(crate) bound: Option<(u64, u64)>,
    /// The parts released to a queue outside, and not acquired back.
    pub(crate) outside: Vec<Range<u64>>,
}

impl Held for Buffer {
    const WHAT: &'static str = "VkBuffer";
    fn device(&self) -> u64 {
        self.device
    }
    fn of(gpu: &mut Gpu) -> &mut BTreeMap<u64, Self> {
        &mut gpu.buffers
    }
}

/// What a buffer, or an image, needs of its memory.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Needs {
    pub(crate) size: u64,
    pub(crate) alignment: u64,
    pub(crate) types: u32,
}

impl Needs {
    /// What a buffer of `size` bytes needs, shared or not.
    pub(crate) const fn of_buffer(size: u64, external: u32) -> Self {
        Self {
            size: size.next_multiple_of(BUFFER_ALIGNMENT),
            alignment: BUFFER_ALIGNMENT,
            types: model::buffer_types(external != 0),
        }
    }
}

/// The rules of `VkBindBufferMemoryInfo`, and those of `VkBindImageMemoryInfo`, which are the same
/// ones under other numbers.
struct BindRules {
    bound: &'static str,
    offset: &'static str,
    types: &'static str,
    alignment: &'static str,
    size: &'static str,
    dedicated: &'static str,
    exported: &'static str,
    imported: &'static str,
}

const BUFFER_RULES: BindRules = BindRules {
    bound: "VkBindBufferMemoryInfo-buffer-07459",
    offset: "VkBindBufferMemoryInfo-memoryOffset-01031",
    types: "VkBindBufferMemoryInfo-memory-01035",
    alignment: "VkBindBufferMemoryInfo-None-10739",
    size: "VkBindBufferMemoryInfo-None-10741",
    dedicated: "VkBindBufferMemoryInfo-memory-01508",
    exported: "VkBindBufferMemoryInfo-memory-02726",
    imported: "VkBindBufferMemoryInfo-memory-02985",
};

const IMAGE_RULES: BindRules = BindRules {
    bound: "VkBindImageMemoryInfo-image-07460",
    offset: "VkBindImageMemoryInfo-memoryOffset-01046",
    types: "VkBindImageMemoryInfo-pNext-01615",
    alignment: "VkBindImageMemoryInfo-pNext-01616",
    size: "VkBindImageMemoryInfo-pNext-01617",
    dedicated: "VkBindImageMemoryInfo-memory-02628",
    exported: "VkBindImageMemoryInfo-memory-02728",
    imported: "VkBindImageMemoryInfo-memory-02989",
};

impl Gpu {
    /// The bytes allocated of each heap, by every process.
    pub(crate) fn used(&self, out: &mut Outbox<'_, Self>) -> [u64; 2] {
        out.elsewhere(|gpu| gpu.used).into_iter().fold(self.used, |sum, theirs| [sum[0] + theirs[0], sum[1] + theirs[1]])
    }
    /// Whether `size` more bytes fit in `heap`.
    pub(crate) fn fits(&self, heap: u32, size: u64, out: &mut Outbox<'_, Self>) -> bool {
        size <= model::HEAPS[heap as usize].saturating_sub(self.used(out)[heap as usize])
    }

    /// Takes in an allocation.
    pub(crate) fn hold(&mut self, id: u64, memory: Memory) {
        self.used[TYPES[memory.index as usize].heap as usize] += memory.charge;
        self.memories.insert(id, memory);
    }

    /// Lets go of an allocation; answers the bytes to take from the program, if nobody else has
    /// them.
    pub(crate) fn free(&mut self, device: u64, id: u64, out: &mut Outbox<'_, Self>) -> Option<Bytes> {
        let call = "vkFreeMemory";
        self.get::<Memory>(device, id, call, out)?;
        let busy = self.bound_to(id).into_iter().any(|o| self.is_busy(o));
        if busy {
            misuse(out, "vkFreeMemory-memory-00677", format!("{call}: work that uses memory {id:#x} has not ended"));
        }
        let memory = self.memories.remove(&id)?;
        self.used[TYPES[memory.index as usize].heap as usize] -= memory.charge;
        let again = |other: &Memory| matches!((&other.bytes, &memory.bytes), (Bytes::Device(a), Bytes::Device(b)) if a == b);
        let others = memory.lent || self.memories.values().any(again);
        (!others).then_some(memory.bytes)
    }

    /// The buffers and images bound to allocation `id`.
    fn bound_to(&self, id: u64) -> Vec<u64> {
        let buffers = self.buffers.iter().filter(|(_, b)| b.bound.is_some_and(|(m, _)| m == id)).map(|(b, _)| *b);
        let images = self.images.iter().filter(|(_, i)| i.bound.is_some_and(|(m, _)| m == id)).map(|(i, _)| *i);
        buffers.chain(images).collect()
    }

    /// Binds a buffer to memory.
    pub(crate) fn bind_buffer(&mut self, device: u64, buffer: u64, memory: u64, offset: u64, out: &mut Outbox<'_, Self>) {
        let call = "vkBindBufferMemory2";
        let Some(b) = self.get::<Buffer>(device, buffer, call, out) else { return };
        let (needs, external, bound) = (Needs::of_buffer(b.size, b.external), b.external, b.bound.is_some());
        if self.may_bind(device, (buffer, bound), (memory, offset), needs, external, &BUFFER_RULES, call, out)
            && let Some(b) = self.buffers.get_mut(&buffer)
        {
            b.bound = Some((memory, offset));
        }
    }

    /// Binds an image to memory.
    pub(crate) fn bind_image(&mut self, device: u64, image: u64, memory: u64, offset: u64, out: &mut Outbox<'_, Self>) {
        let call = "vkBindImageMemory2";
        let Some(i) = self.get::<Image>(device, image, call, out) else { return };
        let (needs, external, bound) = (i.needs(), i.external, i.bound.is_some());
        let dedicated = external != 0 && i.is_tiled();
        if dedicated && self.memories.get(&memory).is_some_and(|m| m.dedicated != Some(image)) {
            misuse(
                out,
                "VkBindImageMemoryInfo-image-01445",
                format!("{call}: image {image:#x} is shared and tiled, and needs an allocation made for it alone"),
            );
        }
        if self.may_bind(device, (image, bound), (memory, offset), needs, external, &IMAGE_RULES, call, out)
            && let Some(i) = self.images.get_mut(&image)
        {
            i.bound = Some((memory, offset));
        }
    }

    #[expect(clippy::too_many_arguments, reason = "a resource, its memory, and the rules the two must keep")]
    fn may_bind(&mut self, device: u64, (id, bound): (u64, bool), (memory, offset): (u64, u64), needs: Needs, external: u32, rules: &BindRules, call: &str, out: &mut Outbox<'_, Self>) -> bool {
        let Some(m) = self.get::<Memory>(device, memory, call, out) else { return false };
        let breaks = [
            (bound, rules.bound, "is bound already"),
            (offset >= m.size, rules.offset, "is bound past the end of its memory"),
            (needs.types & (1 << m.index) == 0, rules.types, "is bound to memory of a type it may not lie in"),
            (!offset.is_multiple_of(needs.alignment), rules.alignment, "is bound at an offset that is not aligned for it"),
            (needs.size > m.size.saturating_sub(offset), rules.size, "does not fit in its memory"),
            (
                m.dedicated.is_some_and(|d| d != id) || (m.dedicated.is_some() && offset != 0),
                rules.dedicated,
                "is bound to memory made for another resource",
            ),
            (
                m.imported == 0 && m.exports != 0 && m.exports & external == 0,
                rules.exported,
                "is bound to memory that can be exported, and was not made to be shared so",
            ),
            (m.imported & !external != 0, rules.imported, "is bound to imported memory, and was not made to be shared so"),
        ];
        let mut may = true;
        for (_, rule, why) in breaks.iter().filter(|(broken, ..)| *broken) {
            may = false;
            misuse(out, rule, format!("{call}: {id:#x} {why}"));
        }
        may
    }

    /// Destroys a buffer.
    pub(crate) fn destroy_buffer(&mut self, device: u64, id: u64, out: &mut Outbox<'_, Self>) {
        if self.get::<Buffer>(device, id, "vkDestroyBuffer", out).is_none() {
            return;
        }
        if self.is_busy(id) {
            misuse(out, "vkDestroyBuffer-buffer-00922", format!("vkDestroyBuffer: work that uses buffer {id:#x} has not ended"));
        }
        self.buffers.remove(&id);
        self.invalidate(id);
    }

    /// The bytes of a buffer from `offset`, and where they begin.
    pub(crate) fn buffer_bytes(&self, id: u64, offset: u64) -> Option<(Bytes, usize)> {
        let (memory, from) = self.buffers.get(&id)?.bound?;
        let memory = self.memories.get(&memory)?;
        Some((memory.bytes.clone(), usize::try_from(from + offset).ok()?))
    }
}
