//! Fills and copies: where they land, in what order, and by the piece.

use core::sync::atomic::Ordering;

use cleantest_conformance::{Armed, Stop};
use devlib_vulkan::{
    BufferRange, Exports, Memory, OpaqueImport, Outside, QueueAsk, Semaphore, Sharing, Use,
    abi::{VkAccessFlags2, VkExternalMemoryHandleTypeFlags as Handles, VkPipelineStageFlags2},
};
use worldports::{Clock as _, ShareFds, World};

use super::memory::{contents, filled};
use crate::conformance::bench::{Area, Bench, PATIENCE, Program, made, require};

const SIZE: u64 = 1 << 18;

/// A fill and a copy with offsets touch their own ranges and no other byte.
pub(super) fn fill_within_its_range<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let (from, to) = (program.host(4096)?, program.host(4096)?);
    from.write(|i| i);
    to.write(|_| u32::MAX);
    let command = program.begin()?;
    program.fill(command, &to, (256, 512), 7);
    program.copy(command, (&from, 400), (&to, 1000), 1200);
    program.to_host(command, &to);
    program.run(command)?;
    let want = (0..1024_u32).map(|i| match i * 4 {
        256..768 => 7,
        1000..2200 => i - 250 + 100,
        _ => u32::MAX,
    });
    let seen = to.read();
    let wrong = want.zip(&seen).position(|(want, seen)| want != *seen);
    require(wrong.is_none(), || format!("word {wrong:?} is {:?}", wrong.map(|i| seen[i])))
}

/// What a barrier stands between happens in order.
pub(super) fn in_order<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let (a, b, out) = (program.local(SIZE, Exports::empty())?, program.local(SIZE, Exports::empty())?, program.host(SIZE)?);
    for round in 1..=4 {
        let command = program.begin()?;
        program.fill(command, &a, (0, SIZE), round);
        program.in_order(command, &a);
        program.copy(command, (&a, 0), (&b, 0), SIZE);
        program.in_order(command, &b);
        program.fill(command, &a, (0, SIZE), !round);
        program.copy(command, (&b, 0), (&out, 0), SIZE);
        program.to_host(command, &out);
        program.run(command)?;
        require(out.holds(round), || format!("round {round}: a copy overtook the one it waits for"))?;
    }
    Ok(())
}

/// Whether the host sees some words of the old value and some of the new at one look.
fn is_torn<W: World>(area: &Area<W>, old: u32, new: u32) -> bool {
    let sample = || area.words().iter().step_by(1021).map(|w| w.load(Ordering::Relaxed));
    let (mut olds, mut news) = (false, false);
    for word in sample() {
        olds |= word == old;
        news |= word == new;
    }
    olds && news
}

/// A copy lands by the piece: who looks before it has ended sees part of it, and who waits sees
/// all.
pub(super) fn by_the_piece<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const BYTES: u64 = 4 << 20;
    const ROUNDS: u32 = 200;
    let program = bench.program()?;
    let (from, to) = (program.local(BYTES, Exports::empty())?, program.host(BYTES)?);
    let (w, done) = (bench.world(), program.timeline()?);
    filled(&program, &to, 0)?;
    for round in 1..=ROUNDS {
        filled(&program, &from, round)?;
        let command = program.begin()?;
        program.copy(command, (&from, 0), (&to, 0), BYTES);
        program.to_host(command, &to);
        program.submit(command, &[], &[(done.as_ptr(), u64::from(round))])?;
        let mut torn = false;
        let ended = w.spin_poll_by(w.clock().now() + PATIENCE, || {
            torn |= is_torn(&to, round - 1, round);
            match done.value() {
                Ok(value) if value < u64::from(round) => None,
                other => Some(other),
            }
        });
        require(ended == Some(Ok(u64::from(round))), || format!("round {round} ended as {ended:?}"))?;
        require(to.holds(round), || format!("round {round}: the copy said it had ended, and had not"))?;
        if torn {
            return Ok(());
        }
    }
    Err(Stop::Failed(format!("in {ROUNDS} copies of {BYTES} bytes no look saw one half done")))
}

/// A queue that only copies does as one that draws.
pub(super) fn copy_queue<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = Program::new(&bench.card, QueueAsk { family: 1, count: 1 })?;
    let local = program.local(SIZE, Exports::empty())?;
    filled(&program, &local, 0x1234_5678)?;
    let seen = contents(&program, &local)?;
    require(seen.iter().all(|w| *w == 0x1234_5678), || "what the copy queue filled is not what it copied".into())
}

/// One device writes, lets go of the memory and signals; another, which has it and the timeline
/// by import, waits, takes it up and reads.
pub(super) fn handed_between_devices<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (near, far) = (bench.program()?, bench.program()?);
    let ours = near.local(SIZE, Exports::OPAQUE_FD)?;
    let done = near.timeline()?;
    let import = OpaqueImport {
        fd: made("an opaque export", ours.memory.export_opaque_fd())?,
        size: SIZE,
        memory_type: ours.memory.memory_type(),
    };
    // SAFETY: the export of a device on the same card, with its own length and type.
    let memory = made("an opaque import", unsafe { Memory::import_opaque_fd(&far.device, import) })?;
    let theirs = far.over(memory, SIZE, Handles::OPAQUE_FD_BIT)?;
    let fd = made("the timeline's export", done.export_opaque_fd())?;
    // SAFETY: the export of a timeline of a device on the same card.
    let seen = made("the timeline's import", unsafe { Semaphore::import_opaque_fd(&far.device, fd) })?;
    far.keep_timeline(&seen);

    let out = far.host(SIZE)?;
    let part = |area: &Area<A::World>| BufferRange {
        buffer: area.buffer,
        offset: 0,
        size: SIZE,
        sharing: Sharing::Exclusive,
    };
    let stages = VkPipelineStageFlags2::ALL_TRANSFER_BIT;
    for round in 1..=4_u32 {
        // Submitted first, and it waits.
        let take = far.begin()?;
        let access = VkAccessFlags2::TRANSFER_READ_BIT;
        far.barrier(take, &made("an acquire", far.queue.acquire(part(&theirs), Outside::External, Use { stages, access }))?);
        far.copy(take, (&theirs, 0), (&out, 0), SIZE);
        far.to_host(take, &out);
        let access = VkAccessFlags2::TRANSFER_READ_BIT;
        far.barrier(take, &made("a release", far.queue.release(part(&theirs), Outside::External, Use { stages, access }))?);
        let (written, read) = (u64::from(round) * 2 - 1, u64::from(round) * 2);
        far.submit(take, &[(seen.as_ptr(), written)], &[(seen.as_ptr(), read)])?;

        let give = near.begin()?;
        let access = VkAccessFlags2::TRANSFER_WRITE_BIT;
        if round > 1 {
            near.barrier(give, &made("an acquire", near.queue.acquire(part(&ours), Outside::External, Use { stages, access }))?);
        }
        near.fill(give, &ours, (0, SIZE), round);
        near.barrier(give, &made("a release", near.queue.release(part(&ours), Outside::External, Use { stages, access }))?);
        near.submit(give, &[], &[(done.as_ptr(), written)])?;
        near.comes(&done, read)?;
        require(out.holds(round), || format!("round {round}: the reader overtook the writer"))?;
    }
    Ok(())
}
