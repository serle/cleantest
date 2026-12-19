//! The handle through which a fake, or a test, maps and finds a world's device memory.

use core::{ops::Range, ptr::NonNull, time::Duration};
use std::{
    io,
    os::fd::{BorrowedFd, OwnedFd},
    string::String,
    sync::Arc,
    vec::Vec,
};

use super::{Agent, Bar1Charge, Bar1Error, DeviceMemory, Exported, Flush, Health, MapOptions, Memories, Origin, PinnedPages, ProgramMemory, Route};
use crate::{SimOs, device::ProcessId};

/// A world's device memory, as one library file's fakes (or a test) reach it:
/// `p.memories()` on a [`Provider`](crate::provider::Provider), `w.memories()` on a
/// [`SimWorld`](crate::SimWorld).
///
/// ```text
///  map_memory("ring", 64)            a page the program and the engine share
///  map_with("vram", n, MapOptions)      device-only, a GPU's, write-combined
///  memory_at(address)                the memory a device address the program passes back is in
///  register_memory(name, at, len)    the program's own bytes, which a card writes (unsafe)
///  begin_flush / publish / store_fence   the visibility points
/// ```
#[derive(Clone, Copy, Debug)]
pub struct DeviceMemories<'w> {
    pub(super) world: &'w Arc<Memories>,
    /// Whose the memory is that it maps and registers, and whose addresses it knows.
    pub(super) process: ProcessId,
    pub(super) file: &'w str,
    pub(super) os: &'w SimOs,
}

impl<'w> DeviceMemories<'w> {
    pub(crate) fn new(file: &'w str, os: &'w SimOs) -> Self {
        Self {
            world: &os.process.machine.memories,
            process: os.process.id(),
            file,
            os,
        }
    }
    /// Maps whole pages of the world's own, enough for `bytes` (at least one page), which the
    /// program may read and write at [`DeviceMemory::address`].
    ///
    /// # Panics
    ///
    /// When the host refuses the mapping.
    #[must_use]
    pub fn map_memory(&self, name: &str, bytes: usize) -> DeviceMemory {
        DeviceMemory::map((self.world, self.process), name, self.file, bytes, MapOptions::new())
    }
    /// Maps memory the program may not touch: a GPU's device address.
    ///
    /// # Panics
    ///
    /// As [`DeviceMemories::map_memory`].
    #[must_use]
    pub fn map_device_only(&self, name: &str, bytes: usize) -> DeviceMemory {
        DeviceMemory::map((self.world, self.process), name, self.file, bytes, MapOptions::new().device_only())
    }
    /// Maps memory as `how` says.
    ///
    /// # Panics
    ///
    /// As [`DeviceMemories::map_memory`].
    #[must_use]
    pub fn map_with(&self, name: &str, bytes: usize, how: MapOptions) -> DeviceMemory {
        DeviceMemory::map((self.world, self.process), name, self.file, bytes, how)
    }
    /// Returns the device memory of any simulated library of the process that `address` lies in,
    /// and the offset; `None` for an address no fake mapped for it: another process's means nothing
    /// here. Retired memory is found until the world ends.
    #[must_use]
    pub fn memory_at(&self, address: NonNull<u8>) -> Option<(DeviceMemory, usize)> {
        self.world.at(self.process, address.as_ptr().addr())
    }
    /// Registers the program's bytes `[start, start + len)`, which a card then reads and writes
    /// through the handle until [`ProgramMemory::release`].
    ///
    /// # Safety
    ///
    /// What the program promised the real library: the range is valid for reads and writes
    /// until the library is told to let go ([`ProgramMemory::release`]) or the world ends, and the program's accesses to bytes a card may be
    /// writing are atomic words of the width the engine uses there.
    ///
    /// # Panics
    ///
    /// When another world of this process has claimed a byte of the range.
    #[must_use = "the registration is the program's handle; dropped, only `release` or the world's end lets go of its claim"]
    pub unsafe fn register_memory(&self, name: &str, start: NonNull<u8>, len: usize) -> ProgramMemory {
        // SAFETY: the caller's contract, which is `register`'s.
        unsafe { ProgramMemory::register((self.world, self.process), name, self.file, start, len) }
    }
    /// Makes every write of `writer` visible to `reader`, in every memory of the world.
    pub fn publish(&self, writer: Agent, reader: Agent) {
        self.world.publish(writer, reader);
    }
    /// Begins a flush by the GPU `gpu` (its UUID; `None`, the world's rules) of `writer`'s
    /// writes for `reader`.
    pub fn begin_flush(&self, gpu: Option<&str>, writer: Agent, reader: Agent) -> Flush {
        self.world.begin_flush(gpu, writer, reader)
    }
    /// Fences the calling thread's stores: its write-combined stores reach every reader.
    pub fn store_fence(&self) {
        self.world.fence();
    }
    /// Returns how many bytes the host, the GPUs and the cards each still see older than the latest:
    /// `[host, gpu, card]`.
    #[must_use]
    pub fn stale(&self) -> [usize; 3] {
        self.world.stale_counts()
    }

    /// Returns the inventory's GPUs, by UUID, in inventory order.
    #[must_use]
    pub fn gpus(&self) -> Vec<String> {
        self.world.gpus.iter().map(|g| g.uuid.clone()).collect()
    }

    /// Exports `memory` as a dma-buf whose `fdinfo` names `exporter`: a descriptor of the
    /// program's, which an importing fake reads with [`DeviceMemories::dma_buf`]. A mapping of
    /// it is the memory; a host access through a handle needs a CPU bracket from now on.
    ///
    /// # Errors
    ///
    /// The host's refusal of the descriptor; `Unsupported` under Miri, which has no memory file.
    pub fn export_dma_buf(&self, memory: &DeviceMemory, exporter: &str, route: Route) -> io::Result<OwnedFd> {
        self.os.kernel().export_device_memory(memory, exporter, route)
    }
    /// Returns what a dma-buf exported from device memory stands for; `None` for any other
    /// descriptor.
    #[must_use]
    pub fn dma_buf(&self, fd: BorrowedFd<'_>) -> Option<Exported> {
        self.os.kernel().exported_of(fd)
    }

    /// Pins the pages under `[address, address + len)` for a device: counted in `VmPin`
    /// until the [`PinnedPages`] drops.
    ///
    /// # Errors
    ///
    /// `EINVAL` for an empty range or one past the address space; `EFAULT` for secret memory or
    /// a dma-buf's mapping; `ENOMEM` past `RLIMIT_MEMLOCK` without `CAP_IPC_LOCK`.
    pub fn pin(&self, address: NonNull<u8>, len: usize) -> io::Result<PinnedPages> {
        self.os.process.pin(address, len)
    }

    /// Returns the size of `gpu`'s BAR1 in bytes, its entry's `bar1:`; `None` for no such GPU.
    #[must_use]
    pub fn bar1_size(&self, gpu: &str) -> Option<u64> {
        self.world.gpu(gpu).map(|g| g.bar1)
    }
    /// Returns the BAR1 bytes `gpu` has free; `None` for no such GPU.
    #[must_use]
    pub fn bar1_free(&self, gpu: &str) -> Option<u64> {
        self.world.bar1_free(gpu)
    }
    /// Charges `bytes` against `gpu`'s BAR1, given back when the charge drops.
    ///
    /// # Errors
    ///
    /// [`Bar1Error`] when the aperture has not that much free.
    ///
    /// # Panics
    ///
    /// When `gpu` is no GPU of the world's inventory.
    pub fn charge_bar1(&self, gpu: &str, bytes: u64) -> Result<Bar1Charge, Bar1Error> {
        self.world.charge_bar1(gpu, bytes)
    }
    /// Returns whether `gpu`'s atomics on host memory are atomic with the host's.
    #[must_use]
    pub fn host_native_atomics(&self, gpu: &str) -> bool {
        self.world.gpu(gpu).is_some_and(|g| g.native_atomics)
    }

    /// Faults `gpu` now: its calls answer success for `silent` more, then it is lost.
    ///
    /// # Panics
    ///
    /// When `gpu` is no GPU of the world's inventory.
    pub fn fault(&self, gpu: &str, silent: Duration) {
        self.world.fault(gpu, silent);
    }
    /// Returns `gpu`'s health at the world's time now.
    ///
    /// # Panics
    ///
    /// When `gpu` is no GPU of the world's inventory.
    #[must_use]
    pub fn health(&self, gpu: &str) -> Health {
        self.world.health(gpu)
    }

    /// Journals a completion of `range` of `memory` with its origin; after a synthesized
    /// one, a device write into the range is journaled too.
    pub fn completed(&self, memory: &DeviceMemory, range: Range<usize>, origin: Origin) {
        self.world.completed(memory, range, origin);
    }
}
