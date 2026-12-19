//! The images: where their texels are, their layouts, and who owns them.

use std::collections::BTreeMap;

use cleantest_sim::device::Outbox;
use devlib_vulkan::abi::VkImageLayout;

use super::{Bytes, Gpu, Held, Needs, misuse};
use crate::{
    layout::{LINEAR, Layout},
    model,
};

/// An image of one level and one layer.
#[derive(Debug)]
pub(crate) struct Image {
    pub(crate) device: u64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) usage: u32,
    /// The handle types of the memory it may be bound to.
    pub(crate) external: u32,
    pub(crate) exclusive: bool,
    pub(crate) places: Layout,
    pub(crate) bound: Option<(u64, u64)>,
    /// The layout its queues have brought it to.
    pub(crate) layout: VkImageLayout,
    /// Released to a queue outside, and not acquired back.
    pub(crate) outside: bool,
}

impl Image {
    pub(crate) const fn is_tiled(&self) -> bool {
        self.places.modifier != LINEAR
    }
    pub(crate) const fn needs(&self) -> Needs {
        Needs {
            size: self.places.size,
            alignment: self.places.alignment(),
            types: if self.is_tiled() { model::TILED_TYPES } else { model::buffer_types(self.external != 0) },
        }
    }
}

impl Held for Image {
    const WHAT: &'static str = "VkImage";
    fn device(&self) -> u64 {
        self.device
    }
    fn of(gpu: &mut Gpu) -> &mut BTreeMap<u64, Self> {
        &mut gpu.images
    }
}

impl Gpu {
    /// Destroys an image.
    pub(crate) fn destroy_image(&mut self, device: u64, id: u64, out: &mut Outbox<'_, Self>) {
        if self.get::<Image>(device, id, "vkDestroyImage", out).is_none() {
            return;
        }
        if self.is_busy(id) {
            misuse(out, "vkDestroyImage-image-01000", format!("vkDestroyImage: work that uses image {id:#x} has not ended"));
        }
        self.images.remove(&id);
        self.invalidate(id);
    }

    /// The bytes an image lies in, where it begins in them, and its layout.
    pub(crate) fn image_bytes(&self, id: u64) -> Option<(Bytes, usize, Layout)> {
        let image = self.images.get(&id)?;
        let (memory, from) = image.bound?;
        let memory = self.memories.get(&memory)?;
        Some((memory.bytes.clone(), usize::try_from(from).ok()?, image.places))
    }

    /// Overwrites an image whose contents a barrier gave up: the specification lets the driver
    /// leave anything there.
    pub(crate) fn discard(&self, id: u64) {
        /// What a reader finds that should not have looked.
        const NOTHING: u8 = 0x5a;
        if let Some((bytes, from, layout)) = self.image_bytes(id)
            && let Ok(size) = usize::try_from(layout.size)
        {
            bytes.write(from, &vec![NOTHING; size]);
        }
    }
}
