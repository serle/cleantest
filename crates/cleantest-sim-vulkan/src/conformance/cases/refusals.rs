//! What a refused call leaves: the world refuses it, the library is not called, and the next one
//! works.

use core::ptr::null_mut;

use cleantest_conformance::{Armed, Stop};
use devlib_vulkan::{
    Device, DeviceSpec, Exports, Image, ImageSpec, Instance, InstanceSpec, Memory, OpaqueImport, Properties, QueueAsk, Refusal,
    abi::{VkFormat, VkImageUsageFlags, VkResult},
    vkAllocateMemory, vkBindImageMemory2, vkCreateDevice, vkCreateImage, vkCreateInstance, vkGetMemoryFdKHR, vkQueueSubmit2,
};
use worldports::{Call as _, ShareFds};

use super::memory::plain;
use crate::conformance::{
    bench::{Bench, made, require, told},
    tables::Setup,
};

const NO_MEMORY: (&str, VkResult) = ("ERROR_OUT_OF_HOST_MEMORY", VkResult::ERROR_OUT_OF_HOST_MEMORY);

/// Refuses the next call of `entry` with `reason`, runs `attempt`, which answers what it was
/// told, and checks that this is `code` and that the library was not called.
fn refused<A: Armed>(bench: &Bench<'_, A>, entry: &'static str, (reason, code): (&'static str, VkResult), attempt: impl FnOnce() -> Option<VkResult>) -> Result<(), Stop> {
    let before = bench.armed.told(entry);
    bench.armed.refuse_next(entry, reason);
    let got = attempt();
    let after = bench.armed.told(entry);
    require(got == Some(code), || format!("{entry} refused with {reason} answered {got:?}, not {code}"))?;
    require(after.refused == before.refused + 1, || format!("{entry} was not refused once: {before:?}, then {after:?}"))?;
    require(after.succeeded == before.succeeded, || format!("{entry} ran although it was refused"))
}

/// The code the library, or the world for it, refused with.
fn code(why: &Refusal) -> Option<VkResult> {
    if let Refusal::Vulkan(code) = why { Some(*code) } else { None }
}

pub(super) fn instance<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let setup = made("the loader", Setup::resolve(bench.world()))?;
    let make = || Instance::new(&setup, InstanceSpec::default());
    refused(bench, vkCreateInstance::ENTRY, NO_MEMORY, || make().err().and_then(|e| code(e.error())))?;
    made("the next instance", make()).map(drop)
}

pub(super) fn device<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let queues = [QueueAsk { family: 0, count: 1 }];
    let spec = || DeviceSpec {
        queues: &queues,
        ..DeviceSpec::default()
    };
    let make = || Device::new(&bench.card, spec());
    refused(bench, vkCreateDevice::ENTRY, NO_MEMORY, || make().err().and_then(|e| code(e.error())))?;
    made("the next device", make()).map(drop)
}

pub(super) fn memory<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let spec = plain(&program, Exports::empty())?;
    let full = ("ERROR_OUT_OF_DEVICE_MEMORY", VkResult::ERROR_OUT_OF_DEVICE_MEMORY);
    let make = || Memory::new(&program.device, spec);
    refused(bench, vkAllocateMemory::ENTRY, full, || make().err().and_then(|e| code(e.error())))?;
    made("the next allocation", make()).map(drop)
}

pub(super) fn export<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let memory = made("memory", Memory::new(&program.device, plain(&program, Exports::OPAQUE_FD)?))?;
    let full = ("ERROR_TOO_MANY_OBJECTS", VkResult::ERROR_TOO_MANY_OBJECTS);
    refused(bench, vkGetMemoryFdKHR::ENTRY, full, || memory.export_opaque_fd().err().and_then(|e| code(e.error())))?;
    made("the next export", memory.export_opaque_fd()).map(drop)
}

/// The descriptor of a refused import comes back, and the next import takes it.
pub(super) fn import<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let spec = plain(&program, Exports::OPAQUE_FD)?;
    let memory = made("memory", Memory::new(&program.device, spec))?;
    let import = OpaqueImport {
        fd: made("an export", memory.export_opaque_fd())?,
        size: spec.size,
        memory_type: spec.memory_type,
    };
    let mut back = None;
    refused(bench, vkAllocateMemory::ENTRY, NO_MEMORY, || {
        // SAFETY: the device's own export, with its own length and type.
        let error = unsafe { Memory::import_opaque_fd(&program.device, import) }.err()?;
        let (spec, why) = error.into_parts();
        back = Some(spec);
        code(&why)
    })?;
    let import = back.ok_or_else(|| Stop::Failed("the descriptor did not come back".into()))?;
    // SAFETY: as above.
    made("the next import", unsafe { Memory::import_opaque_fd(&program.device, import) }).map(drop)
}

/// An image is made in steps: whichever is refused, none of it is left.
pub(super) fn image<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let spec = ImageSpec {
        format: VkFormat::B8G8R8A8_UNORM,
        width: 64,
        height: 64,
        usage: VkImageUsageFlags::TRANSFER_DST_BIT,
        modifiers: &[0],
        exports: Exports::DMA_BUF,
        wanted: Properties::DEVICE_LOCAL,
    };
    let make = || Image::new(&program.device, spec);
    for entry in [vkCreateImage::ENTRY, vkAllocateMemory::ENTRY, vkBindImageMemory2::ENTRY] {
        refused(bench, entry, NO_MEMORY, || make().err().and_then(|e| code(e.error())))?;
        let left = program.device.allocations();
        require(left == 0, || format!("{entry} refused left {left} allocations"))?;
    }
    made("the next image", make()).map(drop)
}

pub(super) fn submit<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let done = program.timeline()?;
    let command = program.begin()?;
    program.end(command)?;
    let send = || program.send(&program.queue, command, &[], &[(done.as_ptr(), 1)], null_mut());
    refused(bench, vkQueueSubmit2::ENTRY, NO_MEMORY, || Some(send()))?;
    require(done.value() == Ok(0), || "a refused submission signalled".into())?;
    told("the next vkQueueSubmit2", send(), VkResult::SUCCESS)?;
    program.comes(&done, 1)
}
