//! What is no export of the right kind, or not as long as it is said to be, is refused at import.
//! After some refusals the process is left without the card's memory for a while, so each case has
//! devices of its own and sees that it is to be had again.

use std::io::Error;

use cleantest_conformance::{Armed, Stop};
use devlib_vulkan::{Exports, Memory, MemorySpec, OpaqueImport, Properties, QueueAsk, Refusal, Semaphore, Timeline, abi::VkResult};
use worldports::{FdOf, MemfdFlags, OpaqueFd, Os as _, ShareFds, World};

use super::memory::plain;
use crate::conformance::bench::{Bench, Program, made, require};

const FULL: Refusal = Refusal::Vulkan(VkResult::ERROR_OUT_OF_DEVICE_MEMORY);

fn program<A: Armed>(bench: &Bench<'_, A>) -> Result<Program<A::World>, Stop> {
    Program::new(&bench.another_instance()?, QueueAsk { family: 0, count: 1 })
}

/// A memfd of 64 KiB, which is no export of anything.
fn memfd<W: World>(w: &W) -> Result<OpaqueFd<FdOf<W>>, Stop> {
    let no = |e: Error| Stop::Environment(format!("no memfd: {e}"));
    let fd = w.os().memfd_create(c"no-export", MemfdFlags::CLOEXEC).map_err(no)?;
    Ok(OpaqueFd::new(fd))
}

/// After a refusal the card's memory may be refused to the whole process, and is to be had again
/// once a device has been destroyed. `surely` where the first allocation must be refused.
fn goes_on<A: Armed>(bench: &Bench<'_, A>, after: &Program<A::World>, surely: bool) -> Result<(), Stop> {
    let anew = program(bench)?;
    let (card, host) = (plain(after, Exports::empty())?, Properties::HOST_VISIBLE);
    for (whose, of) in [("its own device", after), ("a new instance", &anew)] {
        let refused = match Memory::new(&of.device, card) {
            Ok(_) => false,
            Err(e) if *e.error() == FULL => true,
            Err(e) => return Err(Stop::Failed(format!("after a refused import, {whose} answered {e}"))),
        };
        require(refused || !surely, || format!("after a refused import, {whose} had the card's memory"))?;
        let memory_type = of.memory_type(card.size, Exports::empty(), host)?;
        made("the host's memory after a refused import", Memory::new(&of.device, MemorySpec { memory_type, ..card }))?;
    }
    drop(program(bench)?);
    for of in [after, &anew] {
        made("memory once a device was destroyed", Memory::new(&of.device, card))?;
    }
    Ok(())
}

/// Offers the driver a memfd as memory, which it refuses.
fn offer_memfd<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>, program: &Program<A::World>) -> Result<(), Stop> {
    let spec = plain(program, Exports::OPAQUE_FD)?;
    let import = OpaqueImport {
        fd: memfd(bench.world())?,
        size: spec.size,
        memory_type: spec.memory_type,
    };
    // SAFETY: not what the function asks for, and what the case is about: the driver looks at the
    // descriptor and refuses it, as it was measured to.
    let error = unsafe { Memory::import_opaque_fd(&program.device, import) }.err();
    let error = error.ok_or_else(|| Stop::Failed("a memfd came in as memory".into()))?;
    require(*error.error() == FULL, || format!("a memfd as memory answered {error}"))
}

/// A descriptor that is no memory is refused as memory. Freeing some of the card's memory makes it
/// to be had again, as destroying a device does.
pub(super) fn wrong_kind<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = program(bench)?;
    let spec = plain(&program, Exports::empty())?;
    let held = made("memory", Memory::new(&program.device, spec))?;
    offer_memfd(bench, &program)?;
    drop(held);
    made("memory once some was freed", Memory::new(&program.device, spec))?;

    offer_memfd(bench, &program)?;
    goes_on(bench, &program, true)
}

/// And as a semaphore.
pub(super) fn semaphore_wrong_kind<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = program(bench)?;
    // SAFETY: the label is false, which is what the case is about.
    let fd = unsafe { memfd(bench.world())?.label::<Timeline>() };
    // SAFETY: as in `wrong_kind`.
    let error = unsafe { Semaphore::<_, Timeline>::import_opaque_fd(&program.device, fd) }.err();
    let error = error.ok_or_else(|| Stop::Failed("a memfd came in as a semaphore".into()))?;
    let refused = Refusal::Vulkan(VkResult::ERROR_INITIALIZATION_FAILED);
    require(*error.error() == refused, || format!("a memfd as a semaphore answered {error}"))?;
    goes_on(bench, &program, false)
}

/// An import longer than what was exported is refused.
pub(super) fn too_long<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = program(bench)?;
    let spec = plain(&program, Exports::OPAQUE_FD)?;
    let memory = made("memory", Memory::new(&program.device, spec))?;
    let import = OpaqueImport {
        fd: made("an export", memory.export_opaque_fd())?,
        size: spec.size * 2,
        memory_type: spec.memory_type,
    };
    // SAFETY: the length is false, which is what the case is about: the driver was measured to
    // refuse it, and nothing uses the memory.
    let error = unsafe { Memory::import_opaque_fd(&program.device, import) }.err();
    let error = error.ok_or_else(|| Stop::Failed("an import was longer than the memory".into()))?;
    require(*error.error() == FULL, || format!("an import too long answered {error}"))?;
    goes_on(bench, &program, false)
}
