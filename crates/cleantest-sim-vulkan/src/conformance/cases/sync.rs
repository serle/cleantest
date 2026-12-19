//! Timelines, binary semaphores, sync files and fences, and what holds a submission.

use core::ptr::{null, null_mut};
use std::os::fd::{FromRawFd as _, OwnedFd};

use cleantest_conformance::{Armed, Stop};
use devlib_vulkan::{
    Binary, BinaryHandle, BinarySpec, Semaphore, Timeline, TimelineSpec,
    abi::{VkExportFenceCreateInfo, VkExternalFenceHandleTypeFlags, VkFence, VkFenceCreateInfo, VkFenceGetFdInfoKHR, VkResult},
    vkGetFenceFdKHR,
};
use worldports::{Clock as _, Os as _, ShareFds, SyncFile, World};

use crate::conformance::{
    DEVICE_LOST,
    bench::{Bench, PATIENCE, Program, QUIET, made, require, told},
};

const SIZE: u64 = 1 << 16;

/// The host reads, signals and waits for a timeline.
pub(super) fn timeline<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let clock = bench.world().clock();
    let spec = TimelineSpec { initial: 3, exportable: false };
    let timeline = made("a timeline", Semaphore::<_, Timeline>::new(&program.device, spec))?;
    require(timeline.value() == Ok(3), || format!("a timeline made at 3 is at {:?}", timeline.value()))?;
    let began = clock.now();
    let early = made("a wait", timeline.wait_by(4, began + QUIET))?;
    require(early.is_none(), || "a value nothing signalled was reached".into())?;
    require(clock.now() >= began + QUIET, || "a wait ended before its time and before its value".into())?;
    // SAFETY: 4 is above the counter, and nothing else signals it.
    made("a signal", unsafe { timeline.signal(4) })?;
    for value in [4, 2] {
        program.comes(&timeline, value)?;
    }
    require(timeline.value() == Ok(4), || format!("a timeline signalled to 4 is at {:?}", timeline.value()))
}

/// A timeline opened by another device is the same counter.
pub(super) fn timeline_shared<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let (near, far) = (bench.program()?, bench.program()?);
    let ours = near.timeline()?;
    let fd = made("the timeline's export", ours.export_opaque_fd())?;
    // SAFETY: the export of a timeline of a device on the same card.
    let theirs = made("its import", unsafe { Semaphore::import_opaque_fd(&far.device, fd) })?;
    // SAFETY: above the counter, and nothing else signals it.
    made("a signal", unsafe { theirs.signal(9) })?;
    near.comes(&ours, 9)?;
    let command = near.begin()?;
    near.submit(command, &[], &[(ours.as_ptr(), 10)])?;
    far.comes(&theirs, 10)
}

/// A submission does nothing before what it waits for has come.
pub(super) fn held<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let (gate, done, area) = (program.timeline()?, program.timeline()?, program.host(SIZE)?);
    area.write(|_| 0);
    let command = program.begin()?;
    program.fill(command, &area, (0, SIZE), 7);
    program.to_host(command, &area);
    program.submit(command, &[(gate.as_ptr(), 2)], &[(done.as_ptr(), 1)])?;
    for value in [1, 2] {
        bench.pause();
        let seen = (area.holds(0), done.value());
        // Let go whatever was seen, so that the program can end.
        // SAFETY: each value is above the last, and nothing else signals the gate.
        made("a signal", unsafe { gate.signal(value) })?;
        require(seen == (true, Ok(0)), || format!("a held submission ran: {seen:?}"))?;
    }
    program.comes(&done, 1)?;
    require(area.holds(7), || "a submission that was let go did not do its work".into())
}

/// Submissions on one queue signal in the order they were made.
pub(super) fn order<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let (first, second, area) = (program.timeline()?, program.timeline()?, program.host(SIZE)?);
    for round in 1..=8 {
        let command = program.begin()?;
        program.fill(command, &area, (0, SIZE), round);
        program.to_host(command, &area);
        program.submit(command, &[], &[(first.as_ptr(), u64::from(round))])?;
        program.submit(program.begin()?, &[], &[(second.as_ptr(), u64::from(round))])?;
        program.comes(&second, u64::from(round))?;
        let earlier = first.value();
        require(earlier == Ok(u64::from(round)), || {
            format!("the later submission signalled {round} while the earlier is at {earlier:?}")
        })?;
        require(area.holds(round), || format!("round {round}: the fill had not ended"))?;
    }
    Ok(())
}

/// Two queues take turns by a timeline.
pub(super) fn queues_chained<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let other = program.other.as_ref().ok_or_else(|| Stop::Failed("no second queue".into()))?;
    let (turn, a, b) = (program.timeline()?, program.local(SIZE, Default::default())?, program.host(SIZE)?);
    for round in 1..=4_u32 {
        let at = |n: u64| (turn.as_ptr(), u64::from(round) * 2 - n);
        // The second is submitted first.
        let copy = program.begin()?;
        program.copy(copy, (&a, 0), (&b, 0), SIZE);
        program.to_host(copy, &b);
        program.submit_on(other, copy, &[at(1)], &[at(0)], null_mut())?;
        let fill = program.begin()?;
        program.fill(fill, &a, (0, SIZE), round);
        program.in_order(fill, &a);
        program.submit(fill, &[], &[at(1)])?;
        program.comes(&turn, u64::from(round) * 2)?;
        require(b.holds(round), || format!("round {round}: one queue overtook the other"))?;
    }
    Ok(())
}

/// A binary semaphore lets one submission wait for another, again and again.
pub(super) fn binary<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let other = program.other.as_ref().ok_or_else(|| Stop::Failed("no second queue".into()))?;
    let binary = made("a binary semaphore", Semaphore::<_, Binary>::new(&program.device, BinarySpec::default()))?;
    let (area, out, done) = (program.local(SIZE, Default::default())?, program.host(SIZE)?, program.timeline()?);
    let ended = (1..=4_u32).try_for_each(|round| {
        let fill = program.begin()?;
        program.fill(fill, &area, (0, SIZE), round);
        program.in_order(fill, &area);
        program.submit(fill, &[], &[(binary.as_ptr(), 0)])?;
        let copy = program.begin()?;
        program.copy(copy, (&area, 0), (&out, 0), SIZE);
        program.to_host(copy, &out);
        program.submit_on(other, copy, &[(binary.as_ptr(), 0)], &[(done.as_ptr(), u64::from(round))], null_mut())?;
        program.comes(&done, u64::from(round))?;
        require(out.holds(round), || format!("round {round}: the reader overtook the writer"))
    });
    // The semaphore goes before the program, so its work goes first.
    idle(&program)?;
    ended
}

/// Waits for both queues to have done all they were given.
fn idle<W: World>(program: &Program<W>) -> Result<(), Stop> {
    for queue in [Some(&program.queue), program.other.as_ref()].into_iter().flatten() {
        // SAFETY: the queue is the program's, and no other thread uses it.
        told("vkQueueWaitIdle", unsafe { program.rows.vkQueueWaitIdle(queue.as_ptr()) }, VkResult::SUCCESS)?;
    }
    // SAFETY: the device is live.
    told("vkDeviceWaitIdle", unsafe { program.rows.vkDeviceWaitIdle(program.device.as_ptr()) }, VkResult::SUCCESS)
}

/// A pending signal leaves as a sync file, which the host polls and another submission waits for.
pub(super) fn sync_file<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let (os, clock) = (bench.world().os(), bench.world().clock());
    let spec = BinarySpec {
        exportable: true,
        only: Some(BinaryHandle::SyncFile),
    };
    let signalled = made("a binary semaphore", Semaphore::<_, Binary>::new(&program.device, spec))?;
    let waited = made("a binary semaphore", Semaphore::<_, Binary>::new(&program.device, BinarySpec::default()))?;
    let (gate, done) = (program.timeline()?, program.timeline()?);

    program.submit(program.begin()?, &[(gate.as_ptr(), 1)], &[(signalled.as_ptr(), 0)])?;
    // SAFETY: its signal was submitted just now.
    let file = unsafe { signalled.export_sync_file() };
    let early = file.as_ref().ok().and_then(Option::as_ref).map(|f| f.signalled(os).ok());
    // Let go whatever was seen, so that the program can end.
    // SAFETY: above the counter, and nothing else signals it.
    made("a signal", unsafe { gate.signal(1) })?;
    require(early == Some(Some(false)), || format!("the sync file of a held submission is {early:?}"))?;
    let file = made("a sync file", file)?.ok_or_else(|| Stop::Failed("no sync file came of a pending signal".into()))?;
    let came = made("a poll", file.wait_by(os, clock.now() + PATIENCE))?;
    require(came.is_some(), || "the sync file never signalled".into())?;

    // SAFETY: nothing is pending on it.
    made("a sync file's import", unsafe { waited.import_sync_file(file) })?;
    program.submit(program.begin()?, &[(waited.as_ptr(), 0)], &[(done.as_ptr(), 1)])?;
    program.comes(&done, 1)?;
    idle(&program)
}

/// A fence of the case's, destroyed when it goes.
struct Fence<'p, W: World> {
    program: &'p Program<W>,
    fence: VkFence,
}

impl<'p, W: World> Fence<'p, W> {
    fn new(program: &'p Program<W>, exportable: bool) -> Result<Self, Stop> {
        let export = VkExportFenceCreateInfo {
            handleTypes: VkExternalFenceHandleTypeFlags::SYNC_FD_BIT,
            ..VkExportFenceCreateInfo::new()
        };
        let info = VkFenceCreateInfo {
            pNext: if exportable { (&raw const export).cast() } else { null() },
            ..VkFenceCreateInfo::new()
        };
        let mut fence = null_mut();
        // SAFETY: the device is live, and the structures and the place for the call.
        let code = unsafe { program.rows.vkCreateFence(program.device.as_ptr(), &raw const info, null(), &raw mut fence) };
        told("vkCreateFence", code, VkResult::SUCCESS)?;
        Ok(Self { program, fence })
    }
    fn status(&self) -> VkResult {
        // SAFETY: the fence is live.
        unsafe { self.program.rows.vkGetFenceStatus(self.program.device.as_ptr(), self.fence) }
    }
    fn wait(&self, nanos: u64) -> VkResult {
        // SAFETY: the fence is live, and its handle for the call.
        unsafe { self.program.rows.vkWaitForFences(self.program.device.as_ptr(), 1, &raw const self.fence, 1, nanos) }
    }
}

impl<W: World> Drop for Fence<'_, W> {
    fn drop(&mut self) {
        let (rows, device) = (&self.program.rows, self.program.device.as_ptr());
        // SAFETY: the device is live, and no other thread uses it.
        let _ = unsafe { rows.vkDeviceWaitIdle(device) };
        // SAFETY: the fence is live, and no work is left that signals it.
        unsafe { rows.vkDestroyFence(device, self.fence, null()) };
    }
}

const LONG: u64 = 5_000_000_000;

/// A fence signals when its submission has ended, and is used again once it is reset.
pub(super) fn fence<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let (gate, area) = (program.timeline()?, program.host(SIZE)?);
    let fence = Fence::new(&program, false)?;
    for round in 1..=3_u32 {
        let command = program.begin()?;
        program.fill(command, &area, (0, SIZE), round);
        program.to_host(command, &area);
        program.submit_on(&program.queue, command, &[(gate.as_ptr(), u64::from(round))], &[], fence.fence)?;
        let early = [fence.status(), fence.wait(0), fence.wait(100_000)];
        // SAFETY: above the counter, and nothing else signals it.
        made("a signal", unsafe { gate.signal(u64::from(round)) })?;
        require(early == [VkResult::NOT_READY, VkResult::TIMEOUT, VkResult::TIMEOUT], || {
            format!("a held submission's fence says {early:?}")
        })?;
        told("vkWaitForFences", fence.wait(LONG), VkResult::SUCCESS)?;
        told("vkGetFenceStatus", fence.status(), VkResult::SUCCESS)?;
        require(area.holds(round), || format!("round {round}: the fence signalled before the fill had ended"))?;
        // SAFETY: the fence is live, and its submission has ended.
        let code = unsafe { program.rows.vkResetFences(program.device.as_ptr(), 1, &raw const fence.fence) };
        told("vkResetFences", code, VkResult::SUCCESS)?;
        told("vkGetFenceStatus", fence.status(), VkResult::NOT_READY)?;
    }
    Ok(())
}

/// A fence's pending signal leaves as a sync file, and the fence is as if it had been reset.
pub(super) fn fence_sync_file<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let (os, clock) = (bench.world().os(), bench.world().clock());
    let export = program.rows.offered::<vkGetFenceFdKHR>().ok_or_else(|| Stop::Absent("no fence leaves as a sync file".into()))?;
    let gate = program.timeline()?;
    let fence = Fence::new(&program, true)?;
    program.submit_on(&program.queue, program.begin()?, &[(gate.as_ptr(), 1)], &[], fence.fence)?;
    let info = VkFenceGetFdInfoKHR {
        fence: fence.fence,
        handleType: VkExternalFenceHandleTypeFlags::SYNC_FD_BIT,
        ..VkFenceGetFdInfoKHR::new()
    };
    let mut fd = -1;
    // SAFETY: the fence is live, was made for this, and its signal is pending; the structure and
    // the place are live for the call.
    let code = unsafe { export.vkGetFenceFdKHR(program.device.as_ptr(), &raw const info, &raw mut fd) };
    // SAFETY: above the counter, and nothing else signals it.
    made("a signal", unsafe { gate.signal(1) })?;
    told("vkGetFenceFdKHR", code, VkResult::SUCCESS)?;
    require(fd >= 0, || format!("a pending fence was exported as {fd}"))?;
    // SAFETY: the driver made the descriptor for this program, which closes it.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let fd = os.adopt_fd(fd).map_err(|e| Stop::Environment(format!("the descriptor is not taken in: {}", e.error)))?;
    // SAFETY: the driver exported it as a sync file.
    let file = unsafe { SyncFile::from_exported(fd) };
    let came = made("a poll", file.wait_by(os, clock.now() + PATIENCE))?;
    require(came.is_some(), || "the sync file never signalled".into())?;
    told("vkGetFenceStatus after the export", fence.status(), VkResult::NOT_READY)
}

/// Once the card is gone, whatever waits is told so, and what is submitted too; what the program
/// has is still its to give back.
pub(super) fn device_lost<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let (gate, done) = (program.timeline()?, program.timeline()?);
    program.submit(program.begin()?, &[(gate.as_ptr(), 1)], &[(done.as_ptr(), 1)])?;
    let card = bench.card.facts().device_uuid.to_string();
    if !bench.armed.provoke(&card, DEVICE_LOST) {
        // SAFETY: above the counter, and nothing else signals it.
        made("a signal", unsafe { gate.signal(1) })?;
        return Err(Stop::Owed(format!("nothing took the card {card} away")));
    }
    let lost = VkResult::ERROR_DEVICE_LOST;
    let waited = done.wait_by(1, bench.world().clock().now() + PATIENCE);
    require(waited.as_ref().is_err_and(|e| e.error().to_string().contains(&lost.to_string())), || {
        format!("a wait on a lost device answered {waited:?}")
    })?;
    let command = program.begin()?;
    program.end(command)?;
    told("vkQueueSubmit2", program.send(&program.queue, command, &[], &[], null_mut()), lost)
}
