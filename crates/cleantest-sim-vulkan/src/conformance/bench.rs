//! What a case is given ([`Bench`]), and what it makes: a [`Program`] with a device of its own,
//! and [`Area`]s of memory. Each is given back when its value goes, whatever ended the case.

use core::{
    cell::RefCell,
    fmt::Display,
    ptr::{null, null_mut},
    sync::atomic::{AtomicU32, Ordering},
    time::Duration,
};

use cleantest_conformance::{Armed, Stop};
use devlib_vulkan::{
    BufferUse, Device, DeviceSpec, Exports, Extensions, Image, Instance, InstanceSpec, Memory, MemorySpec, PhysicalDevice, Properties, Queue, QueueAsk, Select, Semaphore, Timeline, TimelineSpec,
    abi::{
        ApiConstants, VK_WHOLE_SIZE, VkAccessFlags2, VkBindBufferMemoryInfo, VkBuffer, VkBufferCopy, VkBufferCreateInfo, VkBufferImageCopy, VkBufferMemoryBarrier2, VkCommandBuffer,
        VkCommandBufferAllocateInfo, VkCommandBufferBeginInfo, VkCommandBufferLevel, VkCommandBufferSubmitInfo, VkCommandBufferUsageFlags, VkCommandPool, VkCommandPoolCreateInfo, VkDependencyInfo,
        VkExtent3D, VkExternalMemoryBufferCreateInfo, VkExternalMemoryHandleTypeFlags, VkFence, VkImageAspectFlags, VkImageLayout, VkImageMemoryBarrier2, VkImageSubresourceLayers,
        VkImageSubresourceRange, VkPipelineStageFlags2, VkResult, VkSemaphore, VkSemaphoreSubmitInfo, VkSharingMode, VkSubmitInfo2,
    },
};
use worldports::{Clock as _, World};

use super::{
    rig::Rig,
    tables::{Record, Rows, Setup},
};

/// How long work that should end is waited for.
pub(crate) const PATIENCE: Duration = Duration::from_secs(5);
/// How long work that is held is watched not ending.
pub(crate) const QUIET: Duration = Duration::from_millis(2);

/// Fails the case unless `held`.
pub(crate) fn require(held: bool, why: impl FnOnce() -> String) -> Result<(), Stop> {
    if held { Ok(()) } else { Err(Stop::Failed(why())) }
}

/// What `what` gave, or the case's failure.
pub(crate) fn made<T, E: Display>(what: &str, got: Result<T, E>) -> Result<T, Stop> {
    got.map_err(|e| Stop::Failed(format!("{what}: {e}")))
}

/// Fails the case unless `call` answered `want`.
pub(crate) fn told(call: &str, got: VkResult, want: VkResult) -> Result<(), Stop> {
    require(got == want, || format!("{call} answered {got}, not {want}"))
}

/// What every case is given: the instance and the card.
pub(crate) struct Bench<'r, A: Armed> {
    pub(crate) armed: &'r A,
    pub(crate) card: PhysicalDevice<A::World>,
    select: Select,
}

impl<'r, A: Armed> Bench<'r, A> {
    /// Starts the library and checks that the card is the one declared.
    pub(crate) fn open(armed: &'r A, rig: &Rig) -> Result<Self, Stop> {
        let select = Select::Index(rig.device);
        let card = card(armed, select)?;
        let facts = card.facts();
        let driver = driver(facts.driver_version);
        if (&facts.name, &driver) != (&rig.name, &rig.driver) {
            return Err(Stop::Environment(format!("device {} is `{}` under driver {driver}, not {rig:?}", rig.device, facts.name)));
        }
        Ok(Self { armed, card, select })
    }

    pub(crate) fn world(&self) -> &'r A::World {
        self.armed.world()
    }

    /// The card, of an instance of its own.
    pub(crate) fn another_instance(&self) -> Result<PhysicalDevice<A::World>, Stop> {
        card(self.armed, self.select)
    }

    /// A device with two queues of family 0, and every extension the card has.
    pub(crate) fn program(&self) -> Result<Program<A::World>, Stop> {
        Program::new(&self.card, QueueAsk { family: 0, count: 2 })
    }

    /// Lets some time pass, in which work that is not held would end.
    pub(crate) fn pause(&self) {
        let clock = self.world().clock();
        clock.sleep_by(clock.now() + QUIET);
    }
}

fn card<A: Armed>(armed: &A, select: Select) -> Result<PhysicalDevice<A::World>, Stop> {
    let no = |e: &dyn Display| Stop::Environment(format!("no Vulkan: {e}"));
    let setup = Setup::resolve(armed.world()).map_err(|e| no(&e))?;
    let instance = Instance::new(&setup, InstanceSpec::default()).map_err(|e| no(&e))?;
    PhysicalDevice::select(&instance, select).map_err(|e| no(&e))
}

/// A version as NVIDIA packs it: ten bits, eight, eight and six.
fn driver(packed: u32) -> String {
    format!("{}.{}.{:02}", packed >> 22, packed >> 14 & 0xff, packed >> 6 & 0xff)
}

/// Every extension the cases use, where the card has it.
pub(crate) fn offered<W: World>(card: &PhysicalDevice<W>) -> Extensions {
    let has = |name| card.facts().offers(name);
    Extensions {
        memory_fd: has(c"VK_KHR_external_memory_fd"),
        dma_buf: has(c"VK_EXT_external_memory_dma_buf"),
        host_pointer: has(c"VK_EXT_external_memory_host"),
        drm_format_modifier: has(c"VK_EXT_image_drm_format_modifier"),
        semaphore_fd: has(c"VK_KHR_external_semaphore_fd"),
        fence_fd: has(c"VK_KHR_external_fence_fd"),
        queue_family_foreign: has(c"VK_EXT_queue_family_foreign"),
        memory_budget: has(c"VK_EXT_memory_budget"),
    }
}

/// A semaphore and the value a submission waits for or signals (ignored for a binary one).
pub(crate) type At = (VkSemaphore, u64);

/// A device and what records on it, given back when dropped, once the device is idle.
pub(crate) struct Program<W: World> {
    pub(crate) device: Device<W>,
    pub(crate) queue: Queue<W>,
    pub(crate) other: Option<Queue<W>>,
    pub(crate) rows: Rows<W>,
    pool: VkCommandPool,
    buffers: RefCell<Vec<VkBuffer>>,
    kept: Kept<W>,
}

/// What a program's work may still use when its case stops early: held until the device is idle.
struct Kept<W: World> {
    memories: RefCell<Vec<Memory<W>>>,
    images: RefCell<Vec<Image<W>>>,
    timelines: RefCell<Vec<Semaphore<W, Timeline>>>,
}

/// Memory and the buffer that is the whole of it.
pub(crate) struct Area<W: World> {
    pub(crate) memory: Memory<W>,
    pub(crate) buffer: VkBuffer,
    pub(crate) size: u64,
}

impl<W: World> Area<W> {
    /// The words of memory the host sees.
    pub(crate) fn words(&self) -> &[AtomicU32] {
        let (Some(at), Ok(len)) = (self.memory.mapped(), usize::try_from(self.size / 4)) else {
            return &[];
        };
        // SAFETY: the memory is mapped for as long as `self` holds it, `size` bytes from a page's
        // start on; the host and the card both reach it by whole words.
        unsafe { core::slice::from_raw_parts(at.as_ptr().cast(), len) }
    }
    pub(crate) fn read(&self) -> Vec<u32> {
        self.words().iter().map(|w| w.load(Ordering::Acquire)).collect()
    }
    pub(crate) fn write(&self, value: impl Fn(u32) -> u32) {
        for (i, word) in (0..).zip(self.words()) {
            word.store(value(i), Ordering::Release);
        }
    }
    /// Whether every word is `value`.
    pub(crate) fn holds(&self, value: u32) -> bool {
        !self.words().is_empty() && self.words().iter().all(|w| w.load(Ordering::Acquire) == value)
    }
}

impl<W: World> Program<W> {
    pub(crate) fn new(card: &PhysicalDevice<W>, ask: QueueAsk) -> Result<Self, Stop> {
        let spec = DeviceSpec {
            queues: &[ask],
            extensions: offered(card),
            ..DeviceSpec::default()
        };
        let device = made("a device", Device::new(card, spec))?;
        let queue = made("its queue", device.queue(ask.family, 0))?;
        let other = if ask.count > 1 { Some(made("its other queue", device.queue(ask.family, 1))?) } else { None };
        let rows: Rows<W> = made("its functions", device.table::<Record>())?;
        let info = VkCommandPoolCreateInfo {
            queueFamilyIndex: ask.family,
            ..VkCommandPoolCreateInfo::new()
        };
        let mut pool = null_mut();
        // SAFETY: the device is live, and the structure and the place for the call.
        let code = unsafe { rows.vkCreateCommandPool(device.as_ptr(), &raw const info, null(), &raw mut pool) };
        told("vkCreateCommandPool", code, VkResult::SUCCESS)?;
        Ok(Self {
            device,
            queue,
            other,
            rows,
            pool,
            buffers: RefCell::default(),
            kept: Kept {
                memories: RefCell::default(),
                images: RefCell::default(),
                timelines: RefCell::default(),
            },
        })
    }

    pub(crate) fn timeline(&self) -> Result<Semaphore<W, Timeline>, Stop> {
        let timeline = made("a timeline", Semaphore::new(&self.device, TimelineSpec { initial: 0, exportable: true }))?;
        self.keep_timeline(&timeline);
        Ok(timeline)
    }
    pub(crate) fn keep_timeline(&self, timeline: &Semaphore<W, Timeline>) {
        self.kept.timelines.borrow_mut().push(timeline.clone());
    }

    pub(crate) fn memory_type(&self, size: u64, exports: Exports, wanted: Properties) -> Result<u32, Stop> {
        Ok(self.needs(size, exports, wanted)?.0)
    }
    /// The first memory type of a buffer of `size` bytes, exported as `exports`, that has
    /// `wanted`, and how many bytes of it the buffer takes.
    fn needs(&self, size: u64, exports: Exports, wanted: Properties) -> Result<(u32, u64), Stop> {
        let of = BufferUse {
            size,
            exports,
            ..BufferUse::storage()
        };
        let needs = made("what a buffer needs", self.device.buffer_requirements(&of))?;
        let found = self.device.physical().facts().memory_types.first(needs.memory_types, wanted);
        let found = found.ok_or_else(|| Stop::Failed(format!("none of the types {:#x} has {wanted:?}", needs.memory_types)))?;
        Ok((found, needs.size))
    }

    /// New memory the host sees, and a buffer over it.
    pub(crate) fn host(&self, size: u64) -> Result<Area<W>, Stop> {
        let seen = Properties::HOST_VISIBLE | Properties::HOST_COHERENT | Properties::HOST_CACHED;
        self.area(size, seen, Exports::empty())
    }
    /// New memory of the card's, exported as `exports`, and a buffer over it.
    pub(crate) fn local(&self, size: u64, exports: Exports) -> Result<Area<W>, Stop> {
        self.area(size, Properties::DEVICE_LOCAL, exports)
    }
    pub(crate) fn area(&self, size: u64, wanted: Properties, exports: Exports) -> Result<Area<W>, Stop> {
        let (memory_type, whole) = self.needs(size, exports, wanted)?;
        let spec = MemorySpec {
            size: whole,
            memory_type,
            exports,
            mapped: wanted.contains(Properties::HOST_VISIBLE),
        };
        let memory = made("memory", Memory::new(&self.device, spec))?;
        self.over(memory, size, exports.handle_types())
    }

    /// A buffer over the first `size` bytes of `memory`, which is shared as `handles`.
    pub(crate) fn over(&self, memory: Memory<W>, size: u64, handles: VkExternalMemoryHandleTypeFlags) -> Result<Area<W>, Stop> {
        let external = VkExternalMemoryBufferCreateInfo {
            handleTypes: handles,
            ..VkExternalMemoryBufferCreateInfo::new()
        };
        let of = BufferUse { size, ..BufferUse::storage() };
        let info = VkBufferCreateInfo {
            pNext: if handles == VkExternalMemoryHandleTypeFlags::empty() {
                null()
            } else {
                (&raw const external).cast()
            },
            size,
            usage: of.usage,
            sharingMode: VkSharingMode::EXCLUSIVE,
            ..VkBufferCreateInfo::new()
        };
        let device = self.device.as_ptr();
        let mut buffer = null_mut();
        // SAFETY: the device is live, and the structures and the place for the call.
        let code = unsafe { self.rows.vkCreateBuffer(device, &raw const info, null(), &raw mut buffer) };
        told("vkCreateBuffer", code, VkResult::SUCCESS)?;
        self.buffers.borrow_mut().push(buffer);
        self.kept.memories.borrow_mut().push(memory.clone());
        let bind = VkBindBufferMemoryInfo {
            buffer,
            memory: memory.as_ptr(),
            ..VkBindBufferMemoryInfo::new()
        };
        // SAFETY: the buffer is new, and the memory live, of `size` bytes or more and of a type
        // a buffer may lie in.
        let code = unsafe { self.rows.vkBindBufferMemory2(device, 1, &raw const bind) };
        told("vkBindBufferMemory2", code, VkResult::SUCCESS)?;
        Ok(Area { memory, buffer, size })
    }

    /// A command buffer that is being recorded, for one submission.
    pub(crate) fn begin(&self) -> Result<VkCommandBuffer, Stop> {
        let mut command = null_mut();
        told("vkAllocateCommandBuffers", self.allocate(&mut command), VkResult::SUCCESS)?;
        let begin = VkCommandBufferBeginInfo {
            flags: VkCommandBufferUsageFlags::ONE_TIME_SUBMIT_BIT,
            ..VkCommandBufferBeginInfo::new()
        };
        // SAFETY: the command buffer is new.
        let code = unsafe { self.rows.vkBeginCommandBuffer(command, &raw const begin) };
        told("vkBeginCommandBuffer", code, VkResult::SUCCESS)?;
        Ok(command)
    }
    pub(crate) fn allocate(&self, command: &mut VkCommandBuffer) -> VkResult {
        let info = VkCommandBufferAllocateInfo {
            commandPool: self.pool,
            level: VkCommandBufferLevel::PRIMARY,
            commandBufferCount: 1,
            ..VkCommandBufferAllocateInfo::new()
        };
        // SAFETY: the pool is this program's, and the structure and the place live for the call.
        unsafe { self.rows.vkAllocateCommandBuffers(self.device.as_ptr(), &raw const info, command) }
    }

    /// Records a fill of `size` bytes at `offset`.
    pub(crate) fn fill(&self, command: VkCommandBuffer, area: &Area<W>, (offset, size): (u64, u64), word: u32) {
        // SAFETY: the command buffer is being recorded, and the range lies in the live buffer.
        unsafe { self.rows.vkCmdFillBuffer(command, area.buffer, offset, size, word) };
    }

    /// Records a copy of `size` bytes from an offset of one area to an offset of another.
    pub(crate) fn copy(&self, command: VkCommandBuffer, (from, srcOffset): (&Area<W>, u64), (to, dstOffset): (&Area<W>, u64), size: u64) {
        let region = VkBufferCopy { srcOffset, dstOffset, size };
        // SAFETY: the command buffer is being recorded, and both ranges lie in live buffers.
        unsafe { self.rows.vkCmdCopyBuffer(command, from.buffer, to.buffer, 1, &raw const region) };
    }

    /// Records a copy of the whole of `image` from or to the start of an area.
    pub(crate) fn copy_image(&self, command: VkCommandBuffer, area: &Area<W>, image: &Image<W>, into: bool) {
        let region = VkBufferImageCopy {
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
        };
        self.kept.images.borrow_mut().push(image.clone());
        let (image, buffer, rows) = (image.as_ptr(), area.buffer, &self.rows);
        if into {
            // SAFETY: the command buffer is being recorded, the buffer holds the image's texels,
            // and the image is in this layout by then.
            unsafe { rows.vkCmdCopyBufferToImage(command, buffer, image, VkImageLayout::TRANSFER_DST_OPTIMAL, 1, &raw const region) };
        } else {
            // SAFETY: as above, the other way.
            unsafe { rows.vkCmdCopyImageToBuffer(command, image, VkImageLayout::TRANSFER_SRC_OPTIMAL, buffer, 1, &raw const region) };
        }
    }

    /// Records a barrier that orders the copies before it and after it, and moves `image`.
    pub(crate) fn lay_out(&self, command: VkCommandBuffer, image: &Image<W>, oldLayout: VkImageLayout, newLayout: VkImageLayout) {
        let ignored = ApiConstants::QUEUE_FAMILY_IGNORED.0;
        let barrier = VkImageMemoryBarrier2 {
            srcStageMask: VkPipelineStageFlags2::ALL_TRANSFER_BIT,
            srcAccessMask: VkAccessFlags2::TRANSFER_WRITE_BIT,
            dstStageMask: VkPipelineStageFlags2::ALL_TRANSFER_BIT,
            dstAccessMask: VkAccessFlags2::TRANSFER_READ_BIT | VkAccessFlags2::TRANSFER_WRITE_BIT,
            oldLayout,
            newLayout,
            srcQueueFamilyIndex: ignored,
            dstQueueFamilyIndex: ignored,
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
        // SAFETY: the command buffer is being recorded, and the image is live and the device's.
        unsafe { self.rows.vkCmdPipelineBarrier2(command, &raw const dependency) };
    }

    /// Records one barrier of an area.
    pub(crate) fn barrier(&self, command: VkCommandBuffer, barrier: &VkBufferMemoryBarrier2) {
        let dependency = VkDependencyInfo {
            bufferMemoryBarrierCount: 1,
            pBufferMemoryBarriers: barrier,
            ..VkDependencyInfo::new()
        };
        // SAFETY: the command buffer is being recorded, and the barrier names a live buffer.
        unsafe { self.rows.vkCmdPipelineBarrier2(command, &raw const dependency) };
    }
    fn after_writes(&self, command: VkCommandBuffer, area: &Area<W>, dstStageMask: VkPipelineStageFlags2, dstAccessMask: VkAccessFlags2) {
        let ignored = ApiConstants::QUEUE_FAMILY_IGNORED.0;
        self.barrier(
            command,
            &VkBufferMemoryBarrier2 {
                srcStageMask: VkPipelineStageFlags2::ALL_TRANSFER_BIT,
                srcAccessMask: VkAccessFlags2::TRANSFER_WRITE_BIT,
                dstStageMask,
                dstAccessMask,
                srcQueueFamilyIndex: ignored,
                dstQueueFamilyIndex: ignored,
                buffer: area.buffer,
                size: VK_WHOLE_SIZE,
                ..VkBufferMemoryBarrier2::new()
            },
        );
    }
    /// Records what makes the copies behind it wait for those before it.
    pub(crate) fn in_order(&self, command: VkCommandBuffer, area: &Area<W>) {
        let next = VkAccessFlags2::TRANSFER_READ_BIT | VkAccessFlags2::TRANSFER_WRITE_BIT;
        self.after_writes(command, area, VkPipelineStageFlags2::ALL_TRANSFER_BIT, next);
    }
    /// Records what makes the writes to `area` visible to the host.
    pub(crate) fn to_host(&self, command: VkCommandBuffer, area: &Area<W>) {
        self.after_writes(command, area, VkPipelineStageFlags2::HOST_BIT, VkAccessFlags2::HOST_READ_BIT);
    }

    /// Ends `command` and submits it on the first queue.
    pub(crate) fn submit(&self, command: VkCommandBuffer, waits: &[At], signals: &[At]) -> Result<(), Stop> {
        self.submit_on(&self.queue, command, waits, signals, null_mut())
    }
    pub(crate) fn submit_on(&self, queue: &Queue<W>, command: VkCommandBuffer, waits: &[At], signals: &[At], fence: VkFence) -> Result<(), Stop> {
        self.end(command)?;
        told("vkQueueSubmit2", self.send(queue, command, waits, signals, fence), VkResult::SUCCESS)
    }
    pub(crate) fn end(&self, command: VkCommandBuffer) -> Result<(), Stop> {
        // SAFETY: the command buffer is being recorded.
        let code = unsafe { self.rows.vkEndCommandBuffer(command) };
        told("vkEndCommandBuffer", code, VkResult::SUCCESS)
    }
    /// What `vkQueueSubmit2` answers for a command buffer that has ended.
    pub(crate) fn send(&self, queue: &Queue<W>, command: VkCommandBuffer, waits: &[At], signals: &[At], fence: VkFence) -> VkResult {
        let all = |list: &[At]| -> Vec<VkSemaphoreSubmitInfo> {
            list.iter()
                .map(|&(semaphore, value)| VkSemaphoreSubmitInfo {
                    semaphore,
                    value,
                    stageMask: VkPipelineStageFlags2::ALL_COMMANDS_BIT,
                    ..VkSemaphoreSubmitInfo::new()
                })
                .collect()
        };
        let count = |list: &[VkSemaphoreSubmitInfo]| u32::try_from(list.len()).unwrap_or(u32::MAX);
        let (waits, signals) = (all(waits), all(signals));
        let command = VkCommandBufferSubmitInfo {
            commandBuffer: command,
            ..VkCommandBufferSubmitInfo::new()
        };
        let submit = VkSubmitInfo2 {
            waitSemaphoreInfoCount: count(&waits),
            pWaitSemaphoreInfos: waits.as_ptr(),
            commandBufferInfoCount: 1,
            pCommandBufferInfos: &raw const command,
            signalSemaphoreInfoCount: count(&signals),
            pSignalSemaphoreInfos: signals.as_ptr(),
            ..VkSubmitInfo2::new()
        };
        // SAFETY: the queue is this program's, used from one thread; the command buffer has
        // ended; the semaphores and the fence are live, and the structures for the call.
        unsafe { self.rows.vkQueueSubmit2(queue.as_ptr(), 1, &raw const submit, fence) }
    }

    /// Submits `command`, whose writes the host is to see, and waits for it to end.
    pub(crate) fn run(&self, command: VkCommandBuffer) -> Result<(), Stop> {
        let done = self.timeline()?;
        self.submit(command, &[], &[(done.as_ptr(), 1)])?;
        self.comes(&done, 1)
    }

    /// Waits for `semaphore` to reach `value`.
    pub(crate) fn comes(&self, semaphore: &Semaphore<W, Timeline>, value: u64) -> Result<(), Stop> {
        let clock = self.device.world().clock();
        let came = made("vkWaitSemaphores", semaphore.wait_by(value, clock.now() + PATIENCE))?;
        require(came.is_some(), || format!("a timeline that was to reach {value} is at {:?} after {PATIENCE:?}", semaphore.value()))
    }
}

impl<W: World> Drop for Program<W> {
    fn drop(&mut self) {
        let device = self.device.as_ptr();
        // SAFETY: the device is live, and no other thread uses it. A device that is lost answers
        // so, and has no work left.
        let _ = unsafe { self.rows.vkDeviceWaitIdle(device) };
        for buffer in self.buffers.borrow_mut().drain(..) {
            // SAFETY: the buffer is this program's, and no work on it is left.
            unsafe { self.rows.vkDestroyBuffer(device, buffer, null()) };
        }
        // SAFETY: as above; the command buffers go with it.
        unsafe { self.rows.vkDestroyCommandPool(device, self.pool, null()) };
    }
}
