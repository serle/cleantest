//! What the simulated GPU is: an RTX A1000 as driver 580.196.07 shows it ([`Model`]), and the
//! times its work takes.

use core::time::Duration;

use cleantest_sim::device::Window;
use devlib_cuda::abi::CUdevice_attribute as A;

/// One model of GPU.
#[derive(Debug)]
pub(crate) struct Model {
    pub(crate) name: &'static str,
    /// Its memory in bytes.
    pub(crate) memory: u64,
    /// What `cuDeviceGetAttribute` answers, by attribute. One that is not here was not read from
    /// the real card, and fails the test that asks for it.
    pub(crate) attributes: &'static [(A, i32)],
}

/// The bytes a piece of memory made with `cuMemCreate` is a multiple of, and an address range.
pub(crate) const GRANULARITY: usize = 2 << 20;
/// The calls a stream holds, the one under way included, before the next waits for room. A host
/// function takes none.
pub(crate) const QUEUE: usize = 1020;
/// The operations one batch may hold.
pub(crate) const BATCH: u32 = 255;
/// The threads a block may have, and the shared memory.
pub(crate) const MAX_BLOCK: u32 = 1024;
pub(crate) const MAX_SHARED: u32 = 49_152;
/// The largest address range the driver reserves.
pub(crate) const MAX_RESERVED: usize = 1 << 47;
/// The newest PTX the driver compiles.
pub(crate) const PTX: (u32, u32) = (9, 0);
/// The driver's version.
pub(crate) const DRIVER: i32 = 13_000;

const fn micros(least: u64, most: u64) -> Window {
    Window::new(Duration::from_micros(least), Duration::from_micros(most))
}

/// How long a stream takes over a word, a copy or an event.
pub(crate) const USUAL: Window = micros(1, 10);
/// How long a kernel takes, and one step of a kernel that takes several.
pub(crate) const KERNEL: Window = micros(5, 80);
/// How long after a kernel crashed the calls begin to say so: it was seen after 140 to 290 ms.
pub(crate) const SILENT: Window = Window::new(Duration::from_millis(140), Duration::from_millis(290));

pub(crate) const A1000: Model = Model {
    name: "NVIDIA RTX A1000",
    memory: 8_213_561_344,
    attributes: &[
        (A::MAX_THREADS_PER_BLOCK, 1024),
        (A::MAX_SHARED_MEMORY_PER_BLOCK, 49_152),
        (A::WARP_SIZE, 32),
        (A::MULTIPROCESSOR_COUNT, 18),
        (A::KERNEL_EXEC_TIMEOUT, 0),
        (A::INTEGRATED, 0),
        (A::CAN_MAP_HOST_MEMORY, 1),
        (A::COMPUTE_MODE, 0),
        (A::CONCURRENT_KERNELS, 1),
        (A::ECC_ENABLED, 0),
        (A::PCI_DEVICE_ID, 0),
        (A::UNIFIED_ADDRESSING, 1),
        (A::PCI_DOMAIN_ID, 0),
        (A::COMPUTE_CAPABILITY_MAJOR, 8),
        (A::COMPUTE_CAPABILITY_MINOR, 6),
        (A::STREAM_PRIORITIES_SUPPORTED, 1),
        (A::MANAGED_MEMORY, 1),
        (A::HOST_NATIVE_ATOMIC_SUPPORTED, 0),
        (A::PAGEABLE_MEMORY_ACCESS, 0),
        (A::CONCURRENT_MANAGED_ACCESS, 1),
        (A::CAN_USE_HOST_POINTER_FOR_REGISTERED_MEM, 1),
        (A::COOPERATIVE_LAUNCH, 1),
        (A::CAN_FLUSH_REMOTE_WRITES, 0),
        (A::HOST_REGISTER_SUPPORTED, 1),
        (A::VIRTUAL_MEMORY_MANAGEMENT_SUPPORTED, 1),
        (A::HANDLE_TYPE_POSIX_FILE_DESCRIPTOR_SUPPORTED, 1),
        (A::GPU_DIRECT_RDMA_WITH_CUDA_VMM_SUPPORTED, 1),
        (A::READ_ONLY_HOST_REGISTER_SUPPORTED, 0),
        (A::TIMELINE_SEMAPHORE_INTEROP_SUPPORTED, 1),
        (A::GPU_DIRECT_RDMA_SUPPORTED, 1),
        (A::GPU_DIRECT_RDMA_FLUSH_WRITES_OPTIONS, 1),
        (A::GPU_DIRECT_RDMA_WRITES_ORDERING, 0),
        (A::CAN_USE_64_BIT_STREAM_MEM_OPS, 1),
        (A::CAN_USE_STREAM_WAIT_VALUE_NOR, 1),
        (A::DMA_BUF_SUPPORTED, 1),
        (A::NUMA_ID, -1),
        (A::HOST_NUMA_ID, 0),
    ],
};

impl Model {
    /// The model that answers this name.
    #[cfg(feature = "conformance")]
    pub(crate) fn named(name: &str) -> Option<&'static Self> {
        [&A1000].into_iter().find(|m| m.name == name)
    }
    /// What the card answers for `attribute`; `None` for one nobody read from a real card.
    pub(crate) fn attribute(&self, attribute: A) -> Option<i32> {
        self.attributes.iter().find(|(a, _)| *a == attribute).map(|(_, v)| *v)
    }
}
