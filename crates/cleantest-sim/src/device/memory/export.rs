//! Dma-bufs exported from device memory and the CPU brackets on them.
//!
//! ```text
//!  export_dma_buf(&vram, "nv_dmabuf", Route::Bar)   a descriptor whose fdinfo names the exporter
//!  dma_buf(fd) -> Exported { exporter, route, memory }   what an importing fake reads
//!  DMA_BUF_IOCTL_SYNC start   device → host published; the host may touch it
//!  DMA_BUF_IOCTL_SYNC end     the host's stores fenced and published to the devices
//! ```
//!
//! A host access through a handle of exported memory outside a bracket is a recorded failure
//! that names the memory. The program's own loads and stores through a mapping are not seen.

use core::sync::atomic::Ordering;
use std::string::String;

use super::{Agent, DeviceMemory, Region};

/// How a peer device reaches a dma-buf's pages.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum Route {
    /// Through the exporting GPU's BAR: a card's DMA reaches it.
    Bar,
    /// Host pages.
    Pages,
    /// Only the exporting device's own stacks import it: a card's registration is refused.
    DeviceOnly,
}

/// What a dma-buf exported from device memory stands for: its exporter's name, its route and
/// the memory.
#[derive(Clone, Debug)]
pub struct Exported {
    memory: DeviceMemory,
    route: Route,
    exporter: String,
}

impl Exported {
    pub(crate) fn new(memory: DeviceMemory, route: Route, exporter: &str) -> Self {
        Self {
            memory,
            route,
            exporter: String::from(exporter),
        }
    }
    /// Returns the memory exported.
    #[must_use]
    pub const fn memory(&self) -> &DeviceMemory {
        &self.memory
    }
    /// Returns how a peer reaches it.
    #[must_use]
    pub const fn route(&self) -> Route {
        self.route
    }
    /// Returns the exporter's name, as `fdinfo` shows it (`nv_dmabuf`, `drm`).
    #[must_use]
    pub fn exporter(&self) -> &str {
        &self.exporter
    }
    /// A CPU bracket opens (`end` false) or closes on the dma-buf.
    pub(crate) fn bracket(&self, end: bool) {
        let m = &self.memory;
        if end {
            m.store_fence();
            m.publish(Agent::Host, Agent::Gpu);
            m.publish(Agent::Host, Agent::Card);
            // The kernel accepts an end with no start; the world names it, a program's bug.
            if m.region.brackets.try_update(Ordering::AcqRel, Ordering::Acquire, |n| n.checked_sub(1)).is_err()
                && let Some(world) = m.region.world.upgrade()
            {
                world.fail(m.name(), format_args!("a DMA_BUF_IOCTL_SYNC end on `{}` with no bracket open", m.name()));
            }
        } else {
            m.publish(Agent::Gpu, Agent::Host);
            m.publish(Agent::Card, Agent::Host);
            m.region.brackets.fetch_add(1, Ordering::AcqRel);
        }
    }
}

impl DeviceMemory {
    /// Marks the memory exported as a dma-buf: host accesses need a bracket from now on.
    pub(crate) fn mark_exported(&self) {
        self.region.export_bracketed();
    }
}

impl Region {
    /// The memory is exported as a dma-buf: host accesses need a bracket from now on.
    pub(crate) fn export_bracketed(&self) {
        self.bracketed.store(true, Ordering::Release);
    }
    /// Whether a host access now is outside every bracket of an exported memory.
    pub(crate) fn unbracketed(&self) -> bool {
        self.bracketed.load(Ordering::Acquire) && self.brackets.load(Ordering::Acquire) == 0
    }
}
