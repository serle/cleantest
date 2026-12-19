//! One GPU under both libraries: a CUDA context, and a Vulkan device that fills and copies.

use core::{
    cell::RefCell,
    ptr::{null, null_mut},
    time::Duration,
};

use devlib_cuda::{
    Bound as Cuda, Context, ExternalMemory, ExternalSemaphore, ExternalSpec, MappedBuffer, SemaphoreSpec,
    abi::{CUdeviceptr, CUresult, CUstream},
};
use devlib_vulkan::{
    Bound, BufferUse, Device, DeviceSpec, Exports, Extensions, Image, Instance, InstanceSpec, Memory, MemorySpec, PhysicalDevice, Properties, Queue, QueueAsk, Select, Semaphore, Timeline,
    TimelineSpec, Uuid,
    abi::{
        ApiConstants, VK_WHOLE_SIZE, VkAccessFlags2, VkBindBufferMemoryInfo, VkBuffer, VkBufferCopy, VkBufferCreateInfo, VkBufferImageCopy, VkBufferMemoryBarrier2, VkCommandBuffer,
        VkCommandBufferAllocateInfo, VkCommandBufferBeginInfo, VkCommandBufferLevel, VkCommandBufferSubmitInfo, VkCommandBufferUsageFlags, VkCommandPool, VkCommandPoolCreateInfo, VkDependencyInfo,
        VkDevice, VkExtent3D, VkExternalMemoryBufferCreateInfo, VkExternalMemoryHandleTypeFlags, VkImageAspectFlags, VkImageLayout, VkImageMemoryBarrier2, VkImageSubresourceLayers,
        VkImageSubresourceRange, VkPipelineStageFlags2, VkResult, VkSemaphore, VkSemaphoreSubmitInfo, VkSubmitInfo2,
    },
};
use worldports::{Clock as _, ShareFds, World};

/// How long work that should end is waited for.
pub const PATIENCE: Duration = Duration::from_secs(5);
/// `CU_STREAM_NON_BLOCKING`.
const APART: u32 = 1;

#[devlib::table(library = devlib_cuda::Cuda, requires("gpu:external" = devlib::Version::number(11070)))]
pub struct Gpu {
    cuInit: _,
    cuDeviceGet: _,
    cuDeviceGetUuid_v2: _,
    cuDeviceGetAttribute: _,
    cuDevicePrimaryCtxRetain: _,
    cuDevicePrimaryCtxRelease_v2: _,
    cuCtxPushCurrent_v2: _,
    cuCtxPopCurrent_v2: _,
    cuImportExternalMemory: _,
    cuExternalMemoryGetMappedBuffer: _,
    cuDestroyExternalMemory: _,
    cuImportExternalSemaphore: _,
    cuSignalExternalSemaphoresAsync: _,
    cuWaitExternalSemaphoresAsync: _,
    cuDestroyExternalSemaphore: _,
    cuMemFree_v2: _,
    cuMemCreate: _,
    cuMemRelease: _,
    cuMemExportToShareableHandle: _,
    cuMemGetHandleForAddressRange: _,
    cuMemcpyHtoDAsync_v2: _,
    cuMemcpyAsync: _,
    cuMemcpyDtoH_v2: _,
    cuMemsetD8Async: _,
    cuStreamCreate: _,
    cuStreamDestroy_v2: _,
    cuStreamSynchronize: _,
}

#[devlib::table(library = devlib_vulkan::Vulkan)]
struct Setup {
    vkCreateInstance: _,
}

#[devlib::table(library = devlib_vulkan::Vulkan, per_handle(handle = VkDevice))]
pub struct Rows {
    vkDeviceWaitIdle: _,
    vkCreateBuffer: _,
    vkDestroyBuffer: _,
    vkBindBufferMemory2: _,
    vkCreateCommandPool: _,
    vkDestroyCommandPool: _,
    vkAllocateCommandBuffers: _,
    vkBeginCommandBuffer: _,
    vkEndCommandBuffer: _,
    vkCmdFillBuffer: _,
    vkCmdCopyBuffer: _,
    vkCmdCopyBufferToImage: _,
    vkCmdCopyImageToBuffer: _,
    vkCmdPipelineBarrier2: _,
    vkQueueSubmit2: _,
    vkGetSemaphoreFdKHR: _,
}

/// Checks that each CUDA call succeeds.
macro_rules! cuda {
    ($gpu:expr; $($entry:ident($($arg:expr),* $(,)?);)+) => {$(
        // SAFETY: the context is current, and each argument is a live handle of the case's, an
        // address inside its memory, or a place of its own for the answer.
        let got = unsafe { $gpu.$entry($($arg),*) };
        assert_eq!(got, devlib_cuda::abi::CUresult::SUCCESS, stringify!($entry));
    )+};
}
pub(crate) use cuda;

const OK: VkResult = VkResult::SUCCESS;
const NONE: u32 = ApiConstants::QUEUE_FAMILY_IGNORED.0;
const FOREIGN: u32 = ApiConstants::QUEUE_FAMILY_FOREIGN.0;

/// The card, as each library names it.
pub struct Both<W: World> {
    pub gpu: Cuda<W, &'static Gpu>,
    pub context: Context<W>,
    pub card: PhysicalDevice<W>,
}

impl<W: World> Both<W> {
    pub fn open(w: &W) -> Self {
        let gpu = Gpu::resolve(w).expect("libcuda");
        let context = Context::primary(&gpu, 0).expect("a CUDA device");
        let setup = Setup::resolve(w).expect("the Vulkan loader");
        let instance = Instance::new(&setup, InstanceSpec::default()).expect("an instance");
        let card = PhysicalDevice::select(&instance, Select::Uuid(Uuid(context.uuid().0))).expect("CUDA's device among Vulkan's");
        Self { gpu, context, card }
    }

    /// What `len` bytes at `at` hold, read by CUDA.
    pub fn read(&self, at: CUdeviceptr, len: usize) -> Vec<u8> {
        let mut bytes = vec![0; len];
        cuda!(self.gpu; cuMemcpyDtoH_v2(bytes.as_mut_ptr().cast(), at, len););
        bytes
    }
    pub fn stream(&self) -> Stream<'_, W> {
        let mut stream = null_mut();
        cuda!(self.gpu; cuStreamCreate(&raw mut stream, APART););
        Stream { both: self, stream }
    }
}

impl<W: ShareFds> Both<W> {
    /// Opens `memory` in CUDA, and maps the whole of it.
    pub fn mapped(&self, memory: &Memory<W>) -> MappedBuffer<W> {
        let spec = ExternalSpec {
            fd: memory.export_opaque_fd().expect("an export"),
            size: memory.len(),
            dedicated: false,
        };
        self.import(spec).mapped_buffer(&self.gpu, 0, memory.len()).expect("a buffer")
    }
    pub fn import(&self, spec: ExternalSpec<worldports::FdOf<W>>) -> ExternalMemory<W> {
        // SAFETY: an export of memory of the same card, with its own length.
        unsafe { ExternalMemory::import_opaque_fd(&self.gpu, &self.context, spec) }.expect("an import")
    }
    pub fn semaphore(&self, timeline: &Semaphore<W, Timeline>) -> ExternalSemaphore<W> {
        let fd = timeline.export_opaque_fd().expect("an export").forget_label();
        // SAFETY: an export of a timeline of the same card.
        unsafe { ExternalSemaphore::import_opaque_fd(&self.gpu, &self.context, SemaphoreSpec { fd, timeline: true }) }.expect("an import")
    }
}

/// A CUDA stream, waited for and destroyed when it goes.
pub struct Stream<'b, W: World> {
    both: &'b Both<W>,
    pub stream: CUstream,
}

impl<W: World> Stream<'_, W> {
    pub fn fill(&self, at: CUdeviceptr, byte: u8, len: usize) {
        cuda!(self.both.gpu; cuMemsetD8Async(at, byte, len, self.stream););
    }
    pub fn copy(&self, to: CUdeviceptr, from: CUdeviceptr, len: usize) {
        cuda!(self.both.gpu; cuMemcpyAsync(to, from, len, self.stream););
    }
    pub fn signal(&self, semaphore: &ExternalSemaphore<W>, value: u64) {
        // SAFETY: the stream is live, and each case raises its timelines.
        unsafe { semaphore.signal(&self.both.gpu, self.stream, value) }.expect("a signal");
    }
    pub fn wait(&self, semaphore: &ExternalSemaphore<W>, value: u64) {
        // SAFETY: the stream is live, and something signals the value.
        unsafe { semaphore.wait(&self.both.gpu, self.stream, value) }.expect("a wait");
    }
    pub fn ended(&self) {
        cuda!(self.both.gpu; cuStreamSynchronize(self.stream););
    }
}

impl<W: World> Drop for Stream<'_, W> {
    fn drop(&mut self) {
        // SAFETY: the stream is live, and named no more after this.
        let code = unsafe { self.both.gpu.cuStreamDestroy_v2(self.stream) };
        assert!(code == CUresult::SUCCESS || std::thread::panicking(), "cuStreamDestroy: {code}");
    }
}

/// Memory, and the buffer that is the whole of it.
pub struct Area<W: World> {
    pub memory: Memory<W>,
    pub buffer: VkBuffer,
}

impl<W: World> Area<W> {
    /// What the host sees in it.
    pub fn read(&self) -> Vec<u8> {
        let (at, len) = (self.memory.mapped().expect("memory the host sees"), usize::try_from(self.memory.len()).expect("a length"));
        let mut bytes = vec![0; len];
        // SAFETY: the memory is mapped, `len` bytes long, and no work of the card writes it now.
        unsafe { bytes.as_mut_ptr().copy_from_nonoverlapping(at.as_ptr(), len) };
        bytes
    }
}

/// A semaphore, and the value a submission waits for or signals.
pub type At = (VkSemaphore, u64);

/// A Vulkan device with one queue. What was made on it goes with it, once its work has ended.
pub struct Program<W: World> {
    pub device: Device<W>,
    pub queue: Queue<W>,
    pub rows: Bound<W, Rows>,
    pool: VkCommandPool,
    made: RefCell<Vec<(VkBuffer, Memory<W>)>>,
}

impl<W: World> Program<W> {
    pub fn new(card: &PhysicalDevice<W>) -> Self {
        let spec = DeviceSpec {
            queues: &[QueueAsk { family: 0, count: 1 }],
            extensions: Extensions {
                memory_fd: true,
                semaphore_fd: true,
                dma_buf: true,
                drm_format_modifier: true,
                queue_family_foreign: true,
                ..Extensions::default()
            },
            ..DeviceSpec::default()
        };
        let device = Device::new(card, spec).expect("a device");
        let queue = device.queue(0, 0).expect("its queue");
        let rows = device.table::<Rows>().expect("its functions");
        let mut pool = null_mut();
        // SAFETY: the device is live, and the structure and the place for the call.
        let code = unsafe { rows.vkCreateCommandPool(device.as_ptr(), &VkCommandPoolCreateInfo::new(), null(), &raw mut pool) };
        assert_eq!(code, OK);
        Self {
            device,
            queue,
            rows,
            pool,
            made: RefCell::default(),
        }
    }

    pub fn timeline(&self) -> Semaphore<W, Timeline> {
        Semaphore::new(&self.device, TimelineSpec { initial: 0, exportable: true }).expect("a timeline")
    }

    /// Memory the host sees, and a buffer over it.
    pub fn host(&self, size: u64) -> Area<W> {
        self.area(size, Properties::HOST_VISIBLE | Properties::HOST_COHERENT)
    }
    /// Memory of the first type with `wanted`, which leaves as an opaque descriptor.
    pub fn area(&self, size: u64, wanted: Properties) -> Area<W> {
        let exports = Exports::OPAQUE_FD;
        let of = BufferUse {
            size,
            exports,
            ..BufferUse::storage()
        };
        let needs = self.device.buffer_requirements(&of).expect("what a buffer needs");
        let memory_type = self.device.physical().facts().memory_types.first(needs.memory_types, wanted).expect("a type");
        let spec = MemorySpec {
            size: needs.size,
            memory_type,
            exports,
            mapped: wanted.contains(Properties::HOST_VISIBLE),
        };
        self.over(Memory::new(&self.device, spec).expect("memory"), VkExternalMemoryHandleTypeFlags::OPAQUE_FD_BIT)
    }
    /// A buffer over the whole of `memory`, which is shared as `handles`.
    pub fn over(&self, memory: Memory<W>, handles: VkExternalMemoryHandleTypeFlags) -> Area<W> {
        let external = VkExternalMemoryBufferCreateInfo {
            handleTypes: handles,
            ..VkExternalMemoryBufferCreateInfo::new()
        };
        let info = VkBufferCreateInfo {
            pNext: (&raw const external).cast(),
            size: memory.len(),
            usage: BufferUse::storage().usage,
            ..VkBufferCreateInfo::new()
        };
        let mut buffer = null_mut();
        // SAFETY: the device is live, and the structures and the place for the call.
        assert_eq!(unsafe { self.rows.vkCreateBuffer(self.device.as_ptr(), &raw const info, null(), &raw mut buffer) }, OK);
        self.made.borrow_mut().push((buffer, memory.clone()));
        let bind = VkBindBufferMemoryInfo {
            buffer,
            memory: memory.as_ptr(),
            ..VkBindBufferMemoryInfo::new()
        };
        // SAFETY: the buffer is new, and the memory live, as long as it, and of a type for it.
        assert_eq!(unsafe { self.rows.vkBindBufferMemory2(self.device.as_ptr(), 1, &raw const bind) }, OK);
        Area { memory, buffer }
    }

    /// A command buffer that `record` filled.
    pub fn recorded(&self, record: impl FnOnce(VkCommandBuffer)) -> VkCommandBuffer {
        let info = VkCommandBufferAllocateInfo {
            commandPool: self.pool,
            level: VkCommandBufferLevel::PRIMARY,
            commandBufferCount: 1,
            ..VkCommandBufferAllocateInfo::new()
        };
        let begin = VkCommandBufferBeginInfo {
            flags: VkCommandBufferUsageFlags::ONE_TIME_SUBMIT_BIT,
            ..VkCommandBufferBeginInfo::new()
        };
        let mut command = null_mut();
        // SAFETY: the pool is live, and the structure and the place for the call.
        assert_eq!(unsafe { self.rows.vkAllocateCommandBuffers(self.device.as_ptr(), &raw const info, &raw mut command) }, OK);
        // SAFETY: the command buffer is new.
        assert_eq!(unsafe { self.rows.vkBeginCommandBuffer(command, &raw const begin) }, OK);
        record(command);
        // SAFETY: the command buffer is being recorded.
        assert_eq!(unsafe { self.rows.vkEndCommandBuffer(command) }, OK);
        command
    }
    /// A copy of the whole of one area to another, which the host then sees.
    pub fn copying(&self, from: &Area<W>, to: &Area<W>) -> VkCommandBuffer {
        let size = from.memory.len().min(to.memory.len());
        self.recorded(|command| {
            let region = VkBufferCopy { size, ..VkBufferCopy::default() };
            // SAFETY: the command buffer is being recorded, and the range lies in both buffers.
            unsafe { self.rows.vkCmdCopyBuffer(command, from.buffer, to.buffer, 1, &raw const region) };
            self.to_host(command, to);
        })
    }
    /// A fill of the whole of `area` with one word.
    pub fn filling(&self, area: &Area<W>, word: u32) -> VkCommandBuffer {
        self.recorded(|command| {
            // SAFETY: the command buffer is being recorded, and the buffer is live.
            unsafe { self.rows.vkCmdFillBuffer(command, area.buffer, 0, VK_WHOLE_SIZE, word) };
            self.to_host(command, area);
        })
    }
    fn to_host(&self, command: VkCommandBuffer, area: &Area<W>) {
        let barrier = VkBufferMemoryBarrier2 {
            srcStageMask: VkPipelineStageFlags2::ALL_TRANSFER_BIT,
            srcAccessMask: VkAccessFlags2::TRANSFER_WRITE_BIT,
            dstStageMask: VkPipelineStageFlags2::HOST_BIT,
            dstAccessMask: VkAccessFlags2::HOST_READ_BIT,
            srcQueueFamilyIndex: NONE,
            dstQueueFamilyIndex: NONE,
            buffer: area.buffer,
            size: VK_WHOLE_SIZE,
            ..VkBufferMemoryBarrier2::new()
        };
        let dependency = VkDependencyInfo {
            bufferMemoryBarrierCount: 1,
            pBufferMemoryBarriers: &raw const barrier,
            ..VkDependencyInfo::new()
        };
        // SAFETY: the command buffer is being recorded, and the barrier names a live buffer.
        unsafe { self.rows.vkCmdPipelineBarrier2(command, &raw const dependency) };
    }
    /// A change of `image`'s layout, from and to, between transfers of this queue or between it and
    /// `outside`, the family of whoever reads the image beside Vulkan.
    fn laid_out(&self, command: VkCommandBuffer, image: &Image<W>, [old, new]: [VkImageLayout; 2], [from, to]: [u32; 2]) {
        let transfer = (VkPipelineStageFlags2::ALL_TRANSFER_BIT, VkAccessFlags2::TRANSFER_READ_BIT | VkAccessFlags2::TRANSFER_WRITE_BIT);
        let barrier = VkImageMemoryBarrier2 {
            srcStageMask: transfer.0,
            srcAccessMask: transfer.1,
            dstStageMask: transfer.0,
            dstAccessMask: transfer.1,
            oldLayout: old,
            newLayout: new,
            srcQueueFamilyIndex: from,
            dstQueueFamilyIndex: to,
            image: image.as_ptr(),
            subresourceRange: VkImageSubresourceRange {
                aspectMask: VkImageAspectFlags::COLOR_BIT,
                levelCount: 1,
                layerCount: 1,
                ..VkImageSubresourceRange::default()
            },
            ..VkImageMemoryBarrier2::new()
        };
        let dependency = VkDependencyInfo {
            imageMemoryBarrierCount: 1,
            pImageMemoryBarriers: &raw const barrier,
            ..VkDependencyInfo::new()
        };
        // SAFETY: the command buffer is being recorded, and the image is live.
        unsafe { self.rows.vkCmdPipelineBarrier2(command, &raw const dependency) };
    }
    fn copied_into(&self, command: VkCommandBuffer, from: &Area<W>, image: &Image<W>) {
        let (into, region) = (VkImageLayout::TRANSFER_DST_OPTIMAL, whole(image));
        self.laid_out(command, image, [VkImageLayout::UNDEFINED, into], [NONE; 2]);
        // SAFETY: the command buffer is being recorded; the buffer holds the image's texels, and
        // the image is laid out.
        unsafe { self.rows.vkCmdCopyBufferToImage(command, from.buffer, image.as_ptr(), into, 1, &raw const region) };
    }
    /// A copy of the texels packed in `from` into `image`, whatever it held.
    pub fn drawing(&self, from: &Area<W>, image: &Image<W>) -> VkCommandBuffer {
        self.recorded(|command| self.copied_into(command, from, image))
    }
    /// As [`drawing`](Self::drawing), for a reader beside Vulkan, who has the image after it.
    pub fn handing(&self, from: &Area<W>, image: &Image<W>) -> VkCommandBuffer {
        self.recorded(|command| {
            self.copied_into(command, from, image);
            let layouts = [VkImageLayout::TRANSFER_DST_OPTIMAL, VkImageLayout::GENERAL];
            self.laid_out(command, image, layouts, [self.queue.family(), FOREIGN]);
        })
    }
    /// The texels of an image handed out before, row after row.
    pub fn texels(&self, image: &Image<W>) -> Vec<u8> {
        let size = u64::from(image.width()) * u64::from(image.height()) * 4;
        let (seen, region) = (self.host(size), whole(image));
        let command = self.recorded(|command| {
            self.laid_out(command, image, [VkImageLayout::GENERAL; 2], [FOREIGN, self.queue.family()]);
            // SAFETY: the command buffer is being recorded; the buffer has room for the image's
            // texels, and the image is laid out.
            unsafe { self.rows.vkCmdCopyImageToBuffer(command, image.as_ptr(), VkImageLayout::GENERAL, seen.buffer, 1, &raw const region) };
            self.to_host(command, &seen);
        });
        self.submit(command, &[], &[]);
        self.idle();
        let mut texels = seen.read();
        // The driver rounds the memory up.
        texels.truncate(usize::try_from(size).expect("a length"));
        texels
    }

    pub fn submit(&self, command: VkCommandBuffer, wait: &[At], signal: &[At]) {
        let each = |of: &[At]| -> Vec<VkSemaphoreSubmitInfo> {
            let one = |&(semaphore, value): &At| VkSemaphoreSubmitInfo {
                semaphore,
                value,
                stageMask: VkPipelineStageFlags2::ALL_COMMANDS_BIT,
                ..VkSemaphoreSubmitInfo::new()
            };
            of.iter().map(one).collect()
        };
        let (wait, signal) = (each(wait), each(signal));
        let count = |of: &[VkSemaphoreSubmitInfo]| u32::try_from(of.len()).expect("a few");
        let command = VkCommandBufferSubmitInfo {
            commandBuffer: command,
            ..VkCommandBufferSubmitInfo::new()
        };
        let submit = VkSubmitInfo2 {
            waitSemaphoreInfoCount: count(&wait),
            pWaitSemaphoreInfos: wait.as_ptr(),
            commandBufferInfoCount: 1,
            pCommandBufferInfos: &raw const command,
            signalSemaphoreInfoCount: count(&signal),
            pSignalSemaphoreInfos: signal.as_ptr(),
            ..VkSubmitInfo2::new()
        };
        // SAFETY: the queue is the program's, used from one thread, and what is named is live
        // until the work has ended.
        assert_eq!(unsafe { self.rows.vkQueueSubmit2(self.queue.as_ptr(), 1, &raw const submit, null_mut()) }, OK);
    }
    pub fn idle(&self) {
        // SAFETY: the device is live, and no other thread uses it.
        assert_eq!(unsafe { self.rows.vkDeviceWaitIdle(self.device.as_ptr()) }, OK);
    }
    /// What `area` holds, copied to where the host sees it.
    pub fn contents(&self, area: &Area<W>) -> Vec<u8> {
        let seen = self.host(area.memory.len());
        self.submit(self.copying(area, &seen), &[], &[]);
        self.idle();
        seen.read()
    }
}

impl<W: World> Drop for Program<W> {
    fn drop(&mut self) {
        let device = self.device.as_ptr();
        // SAFETY: the device is live, and no other thread uses it.
        let _ = unsafe { self.rows.vkDeviceWaitIdle(device) };
        for (buffer, _) in self.made.get_mut() {
            // SAFETY: the buffer is live, and no work is left that names it.
            unsafe { self.rows.vkDestroyBuffer(device, *buffer, null()) };
        }
        // SAFETY: as above, for the pool.
        unsafe { self.rows.vkDestroyCommandPool(device, self.pool, null()) };
    }
}

/// The whole of an image, its rows packed in a buffer.
fn whole<W: World>(image: &Image<W>) -> VkBufferImageCopy {
    VkBufferImageCopy {
        imageSubresource: VkImageSubresourceLayers {
            aspectMask: VkImageAspectFlags::COLOR_BIT,
            layerCount: 1,
            ..VkImageSubresourceLayers::default()
        },
        imageExtent: VkExtent3D {
            width: image.width(),
            height: image.height(),
            depth: 1,
        },
        ..VkBufferImageCopy::default()
    }
}

/// Waits until `timeline` has come to `value`.
#[track_caller]
pub fn comes<W: World>(w: &W, timeline: &Semaphore<W, Timeline>, value: u64) {
    let by = w.clock().now() + PATIENCE;
    assert_eq!(timeline.wait_by(value, by), Ok(Some(())), "the timeline at {value}");
}
