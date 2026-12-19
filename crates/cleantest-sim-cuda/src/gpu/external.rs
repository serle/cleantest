//! What another library exported and the program imported: the memory, the buffers mapped from it,
//! and the semaphores a stream signals and waits for.

use cleantest_sim::device::{DeviceMemory, Outbox, SharedSemaphore};
use devlib_cuda::abi::CUdeviceptr;

use super::{
    Gpu, Memory,
    memory::{Bytes, Made, No, Range},
    streams::Op,
};

/// Memory imported with `cuImportExternalMemory`.
#[derive(Debug)]
pub(crate) struct Import {
    memory: DeviceMemory,
    /// The length the program said.
    size: u64,
    context: u64,
}

/// A semaphore imported with `cuImportExternalSemaphore`.
#[derive(Debug)]
pub(crate) struct Semaphore {
    pub(super) word: SharedSemaphore,
    pub(super) context: u64,
}

impl Semaphore {
    pub(crate) const fn new(word: SharedSemaphore, context: u64) -> Self {
        Self { word, context }
    }
}

impl Memory {
    pub(crate) fn open(&mut self, id: u64, memory: DeviceMemory, size: u64, context: u64) {
        self.imports.insert(id, Import { memory, size, context });
    }

    /// Maps `size` bytes of import `id` from `offset`, as far into `pages`, whose addresses no
    /// other mapping has.
    pub(crate) fn map_import(&mut self, id: u64, pages: DeviceMemory, offset: usize, size: usize) -> Result<CUdeviceptr, No> {
        let import = self.imports.get(&id).ok_or(No::Invalid)?;
        let (bytes, context) = (Bytes::Device(import.memory.clone()), import.context);
        let at = self.reserve(pages, offset + size) + offset as u64;
        let range = Range::new(bytes, (offset, size), Made::External(id), context);
        self.ranges.insert(at, range);
        Ok(at)
    }
    /// Whether `[offset, offset + size)` lies in import `id`, as long as the program said it is.
    pub(crate) fn is_in_import(&self, id: u64, offset: u64, size: u64) -> bool {
        let end = offset.checked_add(size).filter(|_| size > 0);
        self.imports.get(&id).zip(end).is_some_and(|(i, end)| end <= i.size)
    }
    /// Unmaps the buffer at `at`; answers the addresses it had.
    pub(crate) fn unmap_import(&mut self, at: CUdeviceptr) -> Option<DeviceMemory> {
        let range = self.release(at, |made| matches!(made, Made::External(_)))?;
        self.reserved.remove(&(at - range.from as u64)).map(|(_, pages)| pages)
    }
    /// Lets go of import `id`; `None` while a buffer is mapped from it.
    pub(crate) fn close(&mut self, id: u64) -> Option<DeviceMemory> {
        if self.ranges.values().any(|r| r.made == Made::External(id)) {
            return None;
        }
        self.imports.remove(&id).map(|i| i.memory)
    }
    /// Lets go of all that `context` imported and mapped.
    pub(super) fn close_all(&mut self, context: u64) -> Vec<DeviceMemory> {
        let mapped = |(at, r): (&CUdeviceptr, &Range)| (r.context == context && matches!(r.made, Made::External(_))).then_some(*at);
        let mapped: Vec<CUdeviceptr> = self.ranges.iter().filter_map(mapped).collect();
        let mut left: Vec<DeviceMemory> = mapped.into_iter().filter_map(|at| self.unmap_import(at)).collect();
        left.extend(self.imports.extract_if(.., |_, i| i.context == context).map(|(_, i)| i.memory));
        left
    }
    /// Whether the library still has `memory` open in some way: one import of two, or the
    /// allocation it was exported from.
    pub(crate) fn has_open(&self, memory: &DeviceMemory) -> bool {
        let mapped = |r: &Range| matches!(&r.bytes, Bytes::Device(m) if m == memory);
        self.imports.values().any(|i| i.memory == *memory) || self.allocations.values().any(|a| a.memory == *memory) || self.ranges.values().any(mapped)
    }
}

impl Gpu {
    /// Destroys a semaphore. One that queued work still names is the program's error.
    pub(crate) fn close_semaphore(&mut self, id: u64, out: &mut Outbox<'_, Self>) {
        let names = |op: &Op| matches!(op, Op::Signal { semaphore, .. } | Op::Take { semaphore, .. } if *semaphore == id);
        if self.streams.values().any(|s| s.work().any(names)) {
            out.fail(format!("cuDestroyExternalSemaphore: a stream still has work that names semaphore {id:#x}"));
        }
        self.semaphores.remove(&id);
    }

    /// The stream has come to a signal: what it wrote before is there for whoever waited.
    pub(super) fn signal(&self, semaphore: u64, value: u64, out: &mut Outbox<'_, Self>) {
        self.memory.publish();
        let Some(s) = self.semaphores.get(&semaphore) else { return };
        let was = s.word.value();
        if !s.word.signal(value) {
            out.fail(format!("cuSignalExternalSemaphoresAsync: semaphore {semaphore:#x} is at {was}, and was signalled to {value}"));
        }
    }
}
