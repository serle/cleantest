//! A program that calls the library by itself, for what the driver crate's own types never do.

use core::ptr::{null, null_mut};

use devlib_vulkan::{
    Bound, Device, DeviceSpec, Extensions, Instance, InstanceSpec, PhysicalDevice, Queue, QueueAsk, Select,
    abi::{
        VkBindBufferMemoryInfo, VkBuffer, VkBufferCreateInfo, VkBufferUsageFlags, VkCommandBuffer, VkCommandBufferAllocateInfo, VkCommandBufferBeginInfo, VkCommandBufferLevel,
        VkCommandBufferSubmitInfo, VkCommandBufferUsageFlags, VkCommandPool, VkCommandPoolCreateInfo, VkDevice, VkDeviceMemory, VkFence, VkMemoryAllocateInfo, VkPipelineStageFlags2, VkResult,
        VkSemaphore, VkSemaphoreCreateInfo, VkSemaphoreSubmitInfo, VkSemaphoreType, VkSemaphoreTypeCreateInfo, VkSubmitInfo2,
    },
};
use worldports::World;

#[devlib::table(library = devlib_vulkan::Vulkan)]
struct Setup {
    vkCreateInstance: _,
}

/// What the program calls by itself.
#[devlib::table(library = devlib_vulkan::Vulkan, per_handle(handle = VkDevice))]
pub struct Rows {
    vkAllocateMemory: _,
    vkFreeMemory: _,
    vkMapMemory: _,
    vkUnmapMemory: _,
    vkCreateBuffer: _,
    vkDestroyBuffer: _,
    vkBindBufferMemory2: _,
    vkCreateSemaphore: _,
    vkDestroySemaphore: _,
    vkSignalSemaphore: _,
    vkWaitSemaphores: _,
    vkCreateFence: _,
    vkDestroyFence: _,
    vkResetFences: _,
    vkCreateCommandPool: _,
    vkDestroyCommandPool: _,
    vkAllocateCommandBuffers: _,
    vkBeginCommandBuffer: _,
    vkEndCommandBuffer: _,
    vkCmdFillBuffer: _,
    vkCmdCopyBuffer: _,
    vkCmdPipelineBarrier2: _,
    vkQueueSubmit2: _,
    vkQueueWaitIdle: _,
}

/// The first card, of a new instance.
pub fn card<W: World>(w: &W) -> PhysicalDevice<W> {
    let setup = Setup::resolve(w).expect("the loader");
    let instance = Instance::new(&setup, InstanceSpec::default()).expect("an instance");
    PhysicalDevice::select(&instance, Select::Index(0)).expect("a card")
}

/// A device with one queue and one command pool, and nothing that gives them back.
pub struct Program<W: World> {
    pub device: Device<W>,
    pub queue: Queue<W>,
    pub rows: Bound<W, Rows>,
    pub pool: VkCommandPool,
}

pub const OK: VkResult = VkResult::SUCCESS;

impl<W: World> Program<W> {
    pub fn new(w: &W) -> Self {
        Self::with(
            &card(w),
            Extensions {
                memory_fd: true,
                semaphore_fd: true,
                ..Extensions::default()
            },
        )
    }
    pub fn with(card: &PhysicalDevice<W>, extensions: Extensions) -> Self {
        let spec = DeviceSpec {
            queues: &[QueueAsk { family: 0, count: 1 }],
            extensions,
            ..DeviceSpec::default()
        };
        let device = Device::new(card, spec).expect("a device");
        let queue = device.queue(0, 0).expect("its queue");
        let rows: Bound<W, Rows> = device.table::<Rows>().expect("its functions");
        let mut pool = null_mut();
        // SAFETY: the device is live, and the structure and the place for the call.
        let code = unsafe { rows.vkCreateCommandPool(device.as_ptr(), &VkCommandPoolCreateInfo::new(), null(), &raw mut pool) };
        assert_eq!(code, OK);
        Self { device, queue, rows, pool }
    }
    pub fn at(&self) -> VkDevice {
        self.device.as_ptr()
    }

    pub fn memory(&self, size: u64, kind: u32) -> (VkResult, VkDeviceMemory) {
        let info = VkMemoryAllocateInfo {
            allocationSize: size,
            memoryTypeIndex: kind,
            ..VkMemoryAllocateInfo::new()
        };
        let mut memory = null_mut();
        // SAFETY: the device is live, and the structure and the place for the call.
        let code = unsafe { self.rows.vkAllocateMemory(self.at(), &raw const info, null(), &raw mut memory) };
        (code, memory)
    }
    pub fn unbound(&self, size: u64, usage: VkBufferUsageFlags) -> VkBuffer {
        let info = VkBufferCreateInfo {
            size,
            usage,
            ..VkBufferCreateInfo::new()
        };
        let mut buffer = null_mut();
        // SAFETY: as above.
        let code = unsafe { self.rows.vkCreateBuffer(self.at(), &raw const info, null(), &raw mut buffer) };
        assert_eq!(code, OK);
        buffer
    }
    pub fn bind(&self, buffer: VkBuffer, memory: VkDeviceMemory, offset: u64) {
        let bind = VkBindBufferMemoryInfo {
            buffer,
            memory,
            memoryOffset: offset,
            ..VkBindBufferMemoryInfo::new()
        };
        // SAFETY: the handles are live; what else is wrong is what a test is about.
        let code = unsafe { self.rows.vkBindBufferMemory2(self.at(), 1, &raw const bind) };
        assert_eq!(code, OK);
    }
    /// A buffer of 64 KiB that is the whole of new memory.
    pub fn buffer(&self) -> (VkBuffer, VkDeviceMemory) {
        let (code, memory) = self.memory(1 << 16, 4);
        assert_eq!(code, OK);
        let buffer = self.unbound(1 << 16, VkBufferUsageFlags::TRANSFER_SRC_BIT | VkBufferUsageFlags::TRANSFER_DST_BIT);
        self.bind(buffer, memory, 0);
        (buffer, memory)
    }

    /// A semaphore, at 0 or not signalled.
    pub fn semaphore(&self, kind: VkSemaphoreType) -> VkSemaphore {
        let kind = VkSemaphoreTypeCreateInfo {
            semaphoreType: kind,
            ..VkSemaphoreTypeCreateInfo::new()
        };
        let info = VkSemaphoreCreateInfo {
            pNext: (&raw const kind).cast(),
            ..VkSemaphoreCreateInfo::new()
        };
        let mut semaphore = null_mut();
        // SAFETY: the device is live, and the structures and the place for the call.
        let code = unsafe { self.rows.vkCreateSemaphore(self.at(), &raw const info, null(), &raw mut semaphore) };
        assert_eq!(code, OK);
        semaphore
    }

    pub fn begin(&self) -> VkCommandBuffer {
        let info = VkCommandBufferAllocateInfo {
            commandPool: self.pool,
            level: VkCommandBufferLevel::PRIMARY,
            commandBufferCount: 1,
            ..VkCommandBufferAllocateInfo::new()
        };
        let mut command = null_mut();
        // SAFETY: the pool is live, and the structure and the place for the call.
        assert_eq!(unsafe { self.rows.vkAllocateCommandBuffers(self.at(), &raw const info, &raw mut command) }, OK);
        assert_eq!(self.begin_again(command), OK);
        command
    }
    pub fn begin_again(&self, command: VkCommandBuffer) -> VkResult {
        let info = VkCommandBufferBeginInfo {
            flags: VkCommandBufferUsageFlags::ONE_TIME_SUBMIT_BIT,
            ..VkCommandBufferBeginInfo::new()
        };
        // SAFETY: the command buffer is live; its state is what a test is about.
        unsafe { self.rows.vkBeginCommandBuffer(command, &raw const info) }
    }
    pub fn end(&self, command: VkCommandBuffer) -> VkResult {
        // SAFETY: as above.
        unsafe { self.rows.vkEndCommandBuffer(command) }
    }
    /// A command buffer that fills `buffer` and has ended.
    pub fn filling(&self, buffer: VkBuffer) -> VkCommandBuffer {
        let command = self.begin();
        // SAFETY: the command buffer is being recorded, and the buffer is live.
        unsafe { self.rows.vkCmdFillBuffer(command, buffer, 0, 1 << 16, 7) };
        assert_eq!(self.end(command), OK);
        command
    }

    pub fn submit(&self, command: VkCommandBuffer, wait: Option<(VkSemaphore, u64)>, signal: Option<(VkSemaphore, u64)>, fence: VkFence) -> VkResult {
        let one = |at: Option<(VkSemaphore, u64)>| -> Vec<VkSemaphoreSubmitInfo> {
            at.into_iter()
                .map(|(semaphore, value)| VkSemaphoreSubmitInfo {
                    semaphore,
                    value,
                    stageMask: VkPipelineStageFlags2::ALL_COMMANDS_BIT,
                    ..VkSemaphoreSubmitInfo::new()
                })
                .collect()
        };
        let (wait, signal) = (one(wait), one(signal));
        let command = VkCommandBufferSubmitInfo {
            commandBuffer: command,
            ..VkCommandBufferSubmitInfo::new()
        };
        let submit = VkSubmitInfo2 {
            waitSemaphoreInfoCount: u32::from(!wait.is_empty()),
            pWaitSemaphoreInfos: wait.as_ptr(),
            commandBufferInfoCount: u32::from(!command.commandBuffer.is_null()),
            pCommandBufferInfos: &raw const command,
            signalSemaphoreInfoCount: u32::from(!signal.is_empty()),
            pSignalSemaphoreInfos: signal.as_ptr(),
            ..VkSubmitInfo2::new()
        };
        // SAFETY: the queue is the program's, used from one thread, and the structures live for
        // the call; what else is wrong is what a test is about.
        unsafe { self.rows.vkQueueSubmit2(self.queue.as_ptr(), 1, &raw const submit, fence) }
    }
    pub fn idle(&self) -> VkResult {
        // SAFETY: the queue is live.
        unsafe { self.rows.vkQueueWaitIdle(self.queue.as_ptr()) }
    }
}
