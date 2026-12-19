//! Memory: the host's and the card's, shared as an opaque descriptor and as a dma-buf, and the
//! host's own pages.

use core::{
    ptr::NonNull,
    sync::atomic::{AtomicU32, Ordering},
};

use cleantest_conformance::{Armed, Stop};
use devlib_vulkan::{
    BufferUse, DmaBufImport, Exports, HostImport, Memory, MemorySpec, OpaqueImport, Properties,
    abi::{VkBufferUsageFlags, VkExternalMemoryHandleTypeFlags as Handles},
};
use worldports::{DescriptorKind, MapFlags, Mapping as _, Os as _, Prot, ShareFds, World};

use crate::conformance::bench::{Area, Bench, Program, made, require};

const SIZE: u64 = 1 << 18;
const WORD: u32 = 0x5eed_f00d;

/// Each word its own, so that one in another's place is seen.
const fn numbered(i: u32) -> u32 {
    i.wrapping_mul(0x9e37_79b9)
}

/// What the card's memory holds, copied to where the host sees it.
pub(super) fn contents<W: World>(program: &Program<W>, area: &Area<W>) -> Result<Vec<u32>, Stop> {
    let seen = program.host(area.size)?;
    let command = program.begin()?;
    program.copy(command, (area, 0), (&seen, 0), area.size);
    program.to_host(command, &seen);
    program.run(command)?;
    Ok(seen.read())
}

/// Fills an area with one word.
pub(super) fn filled<W: World>(program: &Program<W>, area: &Area<W>, word: u32) -> Result<(), Stop> {
    let command = program.begin()?;
    program.fill(command, area, (0, area.size), word);
    program.to_host(command, area);
    program.run(command)
}

fn holds<W: World>(program: &Program<W>, area: &Area<W>, word: u32, what: &str) -> Result<(), Stop> {
    let seen = contents(program, area)?;
    let wrong = seen.iter().position(|w| *w != word);
    require(wrong.is_none(), || format!("{what}: word {wrong:?} of {} is not {word:#x}", seen.len()))
}

/// What the host writes goes through the card's memory and comes back.
pub(super) fn host_and_card<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let (sent, local) = (program.host(SIZE)?, program.local(SIZE, Exports::empty())?);
    sent.write(numbered);
    let command = program.begin()?;
    program.copy(command, (&sent, 0), (&local, 0), SIZE);
    program.run(command)?;
    require(contents(&program, &local)? == sent.read(), || "what came back is not what was sent".into())?;

    // The card's own memory, where the host sees it.
    let seen = program.area(SIZE, Properties::DEVICE_LOCAL | Properties::HOST_VISIBLE, Exports::empty())?;
    seen.write(numbered);
    require(contents(&program, &seen)? == sent.read(), || "the card did not see what the host wrote to its memory".into())
}

/// The import of an opaque export of `area`.
fn opened<W: ShareFds>(program: &Program<W>, area: &Area<W>) -> Result<Memory<W>, Stop> {
    let fd = made("an opaque export", area.memory.export_opaque_fd())?;
    let import = OpaqueImport {
        fd,
        size: area.memory.len(),
        memory_type: area.memory.memory_type(),
    };
    // SAFETY: the export of a device on the same card, with its own length and type.
    made("an opaque import", unsafe { Memory::import_opaque_fd(&program.device, import) })
}

/// An import is the same memory, on another device, both ways.
pub(super) fn opaque<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (near, far) = (bench.program()?, bench.program()?);
    let ours = near.local(SIZE, Exports::OPAQUE_FD)?;
    filled(&near, &ours, WORD)?;
    let theirs = far.over(opened(&far, &ours)?, SIZE, Handles::OPAQUE_FD_BIT)?;
    holds(&far, &theirs, WORD, "the import")?;
    filled(&far, &theirs, !WORD)?;
    holds(&near, &ours, !WORD, "the export")
}

/// Memory lives as long as any who has it open, and a descriptor alone keeps it too.
pub(super) fn opaque_outlives<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let far = bench.program()?;
    let import = {
        let near = bench.program()?;
        let ours = near.local(SIZE, Exports::OPAQUE_FD)?;
        filled(&near, &ours, WORD)?;
        OpaqueImport {
            fd: made("an opaque export", ours.memory.export_opaque_fd())?,
            size: SIZE,
            memory_type: ours.memory.memory_type(),
        }
    };
    // SAFETY: the export of a device on the same card, with its own length and type.
    let memory = made("an import after the export was freed", unsafe { Memory::import_opaque_fd(&far.device, import) })?;
    let theirs = far.over(memory, SIZE, Handles::OPAQUE_FD_BIT)?;
    holds(&far, &theirs, WORD, "memory whose maker is gone")
}

/// The host's memory is shared the same way, and the host sees what the import is given.
pub(super) fn opaque_host<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (near, far) = (bench.program()?, bench.program()?);
    let ours = near.area(SIZE, Properties::HOST_VISIBLE | Properties::HOST_COHERENT, Exports::OPAQUE_FD)?;
    ours.write(numbered);
    let theirs = far.over(opened(&far, &ours)?, SIZE, Handles::OPAQUE_FD_BIT)?;
    require(contents(&far, &theirs)? == ours.read(), || "the import does not hold what the host wrote".into())?;
    filled(&far, &theirs, WORD)?;
    require(ours.holds(WORD), || "the host does not see what went through the import".into())
}

/// The import of a dma-buf of `area`, as a type with `wanted`.
fn opened_dma_buf<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>, program: &Program<A::World>, area: &Area<A::World>, wanted: Properties) -> Result<Memory<A::World>, Stop> {
    let buf = made("a dma-buf", area.memory.export_dma_buf())?;
    let kind = made("its kind", bench.world().os().descriptor_kind(&buf))?;
    require(kind == DescriptorKind::DmaBuf, || format!("an exported dma-buf is {kind:?}"))?;
    // SAFETY: the export is alive while the area is, and what reads it waits for what wrote it.
    made("the import of a dma-buf", unsafe { Memory::import_dma_buf(&program.device, DmaBufImport { buf, wanted }) })
}

/// A dma-buf of the card's memory is the same memory.
pub(super) fn dma_buf<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (near, far) = (bench.program()?, bench.program()?);
    let ours = near.local(SIZE, Exports::DMA_BUF)?;
    filled(&near, &ours, WORD)?;
    let memory = opened_dma_buf(bench, &far, &ours, Properties::DEVICE_LOCAL)?;
    require(memory.memory_type() == 1, || format!("a dma-buf of the card's memory came in as type {}", memory.memory_type()))?;
    let theirs = far.over(memory, SIZE, Handles::DMA_BUF_BIT_EXT)?;
    holds(&far, &theirs, WORD, "the import")?;
    filled(&far, &theirs, !WORD)?;
    holds(&near, &ours, !WORD, "the export")
}

/// And of the host's.
pub(super) fn dma_buf_host<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (near, far) = (bench.program()?, bench.program()?);
    let ours = near.area(SIZE, Properties::HOST_VISIBLE | Properties::HOST_COHERENT, Exports::DMA_BUF)?;
    ours.write(numbered);
    let memory = opened_dma_buf(bench, &far, &ours, Properties::HOST_VISIBLE)?;
    require(memory.memory_type() == 4, || format!("a dma-buf of the host's memory came in as type {}", memory.memory_type()))?;
    let theirs = far.over(memory, SIZE, Handles::DMA_BUF_BIT_EXT)?;
    require(contents(&far, &theirs)? == ours.read(), || "the import does not hold what the host wrote".into())
}

/// The program's own pages become the card's to read and write, and stay the program's.
pub(super) fn host_pointer<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let len = usize::try_from(SIZE).map_err(|e| Stop::Failed(e.to_string()))?;
    let pages = bench.world().os().mmap_anon(len, Prot::READ | Prot::WRITE, MapFlags::SHARED);
    let pages = pages.map_err(|e| Stop::Environment(format!("no pages: {e}")))?;
    let address = NonNull::new(pages.as_ptr()).ok_or_else(|| Stop::Environment("pages at no address".into()))?;
    // SAFETY: the pages are mapped for longer than `words`, and reached by whole words only.
    let words: &[AtomicU32] = unsafe { core::slice::from_raw_parts(address.as_ptr().cast(), len / 4) };
    words.iter().for_each(|w| w.store(WORD, Ordering::Release));

    // The program goes before the pages do.
    let program = bench.program()?;
    // SAFETY: the pages stay mapped until after the memory is freed.
    let memory = made("the import of host pages", unsafe { Memory::import_host(&program.device, HostImport { address, len: SIZE }) })?;
    let theirs = program.over(memory, SIZE, Handles::HOST_ALLOCATION_BIT_EXT)?;
    holds(&program, &theirs, WORD, "the host's pages")?;
    filled(&program, &theirs, !WORD)?;
    require(words.iter().all(|w| w.load(Ordering::Acquire) == !WORD), || {
        "the host does not see what the card wrote to its pages".into()
    })?;
    drop(theirs);
    drop(program);
    require(words.iter().all(|w| w.load(Ordering::Acquire) == !WORD), || "the pages went with the import".into())
}

/// A plain allocation of one page, of the first type a shared buffer may lie in.
pub(super) fn plain<W: World>(program: &Program<W>, exports: Exports) -> Result<MemorySpec, Stop> {
    let of = BufferUse {
        size: 1 << 16,
        usage: VkBufferUsageFlags::TRANSFER_DST_BIT,
        ..BufferUse::storage()
    };
    Ok(MemorySpec {
        size: of.size,
        memory_type: program.memory_type(of.size, exports, Properties::DEVICE_LOCAL)?,
        exports,
        mapped: false,
    })
}
