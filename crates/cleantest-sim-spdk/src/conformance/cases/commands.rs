//! Reads, writes and flushes.

use cleantest_conformance::{Armed, Stop};
use devlib_spdk::abi::spdk_nvme_generic_command_status_code as generic;

use crate::conformance::{
    attached::{Attached, Io},
    bench::{Pages, require, same},
};

fn code(of: generic) -> (u32, u8) {
    (0, u8::try_from(of.0).expect("invariant: a generic code is a byte"))
}

/// A read ends in a poll and never before, with the same bytes each time.
pub(super) fn read<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let queue = on.queue(16, 16)?;
    let (one, two) = (on.memory(8 * on.block())?, on.memory(8 * on.block())?);
    one.fill(|_| 0xa5);
    two.fill(|_| 0x5a);
    let io = Io::default();
    same("a read is taken", queue.read(0, 8, one.at(0), &io), 0)?;
    same("before a poll", (io.ran(), queue.held()), (0, 1))?;
    let count = queue.until("a read", || io.ran() > 0)?;
    same("its end", (count, io.ran(), io.status(), queue.held()), (1, 1, Io::DONE, 0))?;
    for block in 0..8 {
        same("a read of one block", queue.read_now(block, 1, two.at(usize::try_from(block).expect("small") * on.block()))?, Io::DONE)?;
    }
    require(one.bytes() == two.bytes(), || "eight blocks at once are not the eight one by one".into())
}

/// What is written is read back, and the blocks beside it stay as they were.
pub(super) fn write<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    if !on.rig.may_write {
        return Err(Stop::Absent("the rig lets nothing be written".into()));
    }
    let queue = on.queue(16, 16)?;
    let block = on.block();
    let (out, back) = (on.memory(4 * block)?, on.memory(6 * block)?);
    for round in 1..=2_u8 {
        same("what was there", queue.read_now(99, 6, back.at(0))?, Io::DONE)?;
        let before = back.bytes();
        out.fill(|at| u8::try_from(at % 251).expect("small").wrapping_mul(round));
        let (write, flush) = (Io::default(), Io::default());
        same("a write is taken", queue.write(100, 4, out.at(0), &write), 0)?;
        same("before a poll", write.ran(), 0)?;
        queue.until("a write", || write.ran() > 0)?;
        same("a flush is taken", queue.flush(&flush), 0)?;
        queue.until("a flush", || flush.ran() > 0)?;
        same("their ends", (write.status(), flush.status()), (Io::DONE, Io::DONE))?;
        same("the read", queue.read_now(99, 6, back.at(0))?, Io::DONE)?;
        let after = back.bytes();
        require(after[block..5 * block] == out.bytes(), || "other bytes than were written".into())?;
        require(after[..block] == before[..block] && after[5 * block..] == before[5 * block..], || "a block beside them changed".into())?;
    }
    Ok(())
}

/// A read past the end is taken, and the drive refuses it.
pub(super) fn past_the_end<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let queue = on.queue(16, 16)?;
    let memory = on.memory(2 * on.block())?;
    memory.fill(|_| 0xa5);
    for (lba, count) in [(on.rig.blocks, 1), (on.rig.blocks - 1, 2)] {
        same("blocks past the end", queue.read_now(lba, count, memory.at(0))?, code(generic::LBA_OUT_OF_RANGE))?;
    }
    require(memory.bytes().iter().all(|b| *b == 0xa5), || "a refused read wrote into its buffer".into())?;
    same("the last block", queue.read_now(on.rig.blocks - 1, 1, memory.at(0))?, Io::DONE)
}

/// A flag that is none refuses the command, and nothing is called back.
pub(super) fn flags<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let queue = on.queue(16, 16)?;
    let memory = on.memory(on.block())?;
    let io = Io::default();
    same("a flag there is not", queue.read_with(0, 1, memory.at(0), &io, 1 << 2), -libc::EINVAL)?;
    same("what it holds", (queue.held(), io.ran()), (0, 0))
}

/// A read longer than the drive takes is cut into parts, each with a request of its own, and ends
/// once.
pub(super) fn long_read<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    // SAFETY: the controller's namespace.
    let most = unsafe { on.bench.spdk.spdk_nvme_ns_get_max_io_xfer_size(on.ns) };
    let blocks = most / on.rig.block_size;
    let count = 2 * blocks + 1;
    let len = count as usize * on.block();
    let (queue, small) = (on.queue(16, 16)?, on.queue(16, 3)?);
    let (whole, parts) = (on.memory(len)?, on.memory(len)?);
    whole.fill(|_| 0xa5);
    let io = Io::default();
    same("a read of three parts is taken", queue.read(0, count, whole.at(0), &io), 0)?;
    same("its requests", queue.held(), 4)?;
    queue.until("the long read", || io.ran() > 0)?;
    same("its end", (io.ran(), io.status(), queue.held()), (1, Io::DONE, 0))?;
    for part in 0..3 {
        let (lba, n) = (part * blocks, blocks.min(count - part * blocks));
        same("a part", queue.read_now(lba.into(), n, parts.at(lba as usize * on.block()))?, Io::DONE)?;
    }
    require(whole.bytes() == parts.bytes(), || "the long read is not its parts".into())?;
    let never = Io::default();
    same("on a pair that could never hold it", small.read(0, count, whole.at(0), &never), -libc::ENOMEM)?;
    // Refused before a byte is looked at.
    let requests = on.pair_options().io_queue_requests;
    same("more parts than any pair holds", small.read(0, requests * blocks, whole.at(0), &never), -libc::EINVAL)?;
    same("what that holds", (small.held(), never.ran()), (0, 0))?;
    // One part is past the end: the whole fails, once.
    let end = Io::default();
    same("a long read over the end", queue.read(on.rig.blocks - u64::from(blocks), count, whole.at(0), &end), 0)?;
    queue.until("it", || end.ran() > 0)?;
    same("its end", (end.ran(), end.status(), queue.held()), (1, code(generic::LBA_OUT_OF_RANGE), 0))
}

/// Memory the driver was never told of: a drive on the bus is not given it, and the read ends
/// refused, in a poll that does not count it. Over TCP the program's own thread copies, to any
/// address.
pub(super) fn unknown_memory<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let queue = on.queue(16, 16)?;
    let pages = Pages::new(Pages::WHOLE);
    let io = Io::default();
    same("a read is taken", queue.read(0, 1, pages.at(0), &io), 0)?;
    same("before a poll", io.ran(), 0)?;
    let count = queue.until("a read", || io.ran() > 0)?;
    if on.is_on_the_bus() {
        same("its end", (count, io.status()), (0, code(generic::INVALID_FIELD)))?;
        let memory = on.memory(4096)?;
        let odd = Io::default();
        same("a read to an odd address", queue.read(0, 1, memory.at(1), &odd), 0)?;
        queue.until("it", || odd.ran() > 0)?;
        same("its end", odd.status(), code(generic::INVALID_FIELD))?;
        same("the next read", queue.read_now(0, 1, memory.at(0))?, Io::DONE)
    } else {
        same("its end", (count, io.status()), (1, Io::DONE))
    }
}

/// Memory of the program's own, registered, is as good as the env layer's.
pub(super) fn registered_memory<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let spdk = &on.bench.spdk;
    let queue = on.queue(16, 16)?;
    let own = on.memory(4096)?;
    same("a read", queue.read_now(0, 1, own.at(0))?, Io::DONE)?;
    let pages = Pages::new(2 * Pages::WHOLE);
    // SAFETY: whole pages of the program's, which stay until they are unregistered.
    same("the registration", unsafe { spdk.spdk_mem_register(pages.at(0), 2 * Pages::WHOLE) }, 0)?;
    // Over the seam between two huge pages, too.
    let seam = Pages::WHOLE - on.block();
    let read = queue.read_now(0, 1, pages.at(0)).and_then(|one| Ok((one, queue.read_now(0, 2, pages.at(seam))?)));
    // SAFETY: registered above, with no command that names it.
    same("its end", unsafe { spdk.spdk_mem_unregister(pages.at(0), 2 * Pages::WHOLE) }, 0)?;
    same("reads into it", read?, (Io::DONE, Io::DONE))?;
    let wanted = own.bytes();
    let found = |at: usize| pages.read(at, on.block());
    require(found(0) == wanted[..on.block()] && found(seam) == wanted[..on.block()], || {
        "other bytes than the env layer's memory got".into()
    })
}
