//! The admin queue, a reset, and a controller that goes away.

use core::ptr;

use cleantest_conformance::{Armed, Stop};
use devlib_spdk::abi::{self, spdk_nvme_qp_failure_reason as reason};

use crate::conformance::{
    GONE,
    attached::{Attached, Io, PATIENCE, connect, ended},
    bench::{require, same},
};

/// The status of a command its pair had handed over when it was aborted on the bus.
const ABORTED: (u32, u8) = (0, 0x07);
/// The status of one that still waited, and of every one over TCP.
const DELETED: (u32, u8) = (0, 0x08);

/// Sends an admin command as written and polls until it has ended: its status.
fn admin<A: Armed>(on: &Attached<'_, '_, A>, opcode: u16, queue: u16) -> Result<(u32, u8), Stop> {
    let spdk = &on.bench.spdk;
    let mut cmd = abi::spdk_nvme_cmd {
        opc_bits: opcode,
        cdw10: queue.into(),
        ..abi::spdk_nvme_cmd::default()
    };
    let io = Io::default();
    // SAFETY: an attached controller and a command with no data; `io` is kept until it ended.
    let code = unsafe { spdk.spdk_nvme_ctrlr_cmd_admin_raw(on.ctrlr.as_ptr(), &raw mut cmd, ptr::null_mut(), 0, ended, io.context()) };
    same("an admin command is taken", (code, io.ran()), (0, 0))?;
    let polled = on.bench.poll(PATIENCE, || {
        // SAFETY: an attached controller, polled by the one thread there is.
        let code = unsafe { spdk.spdk_nvme_ctrlr_process_admin_completions(on.ctrlr.as_ptr()) };
        (code < 0 || io.ran() > 0).then_some(code)
    });
    require(polled.is_some_and(|code| code >= 0) && io.ran() == 1, || {
        format!("the admin queue answers {polled:?}, with {} ends", io.ran())
    })?;
    Ok(io.status())
}

/// A command the controller does not know ends in a poll of the admin queue, refused.
pub(super) fn admin_command<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    same("an unknown command", admin(on, 0x7a, 0)?, (0, 0x01))
}

/// On the bus a program may delete a pair's queues itself: the delete of the submission queue is
/// answered after each command has ended, and the pair's number is then free again.
pub(super) fn delete_queues<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    const DELETE_SUBMISSION: u16 = 0x00;
    const DELETE_COMPLETION: u16 = 0x04;
    let queue = on.queue(32, 32)?;
    let id = queue.id();
    let memory = on.memory(16 * on.block())?;
    if !on.is_on_the_bus() {
        return same("a delete over a fabric", admin(on, DELETE_SUBMISSION, id)?, (0, 0x01));
    }
    let ios: [Io; 16] = Default::default();
    for (at, io) in ios.iter().enumerate() {
        same("a read is taken", queue.read(0, 1, memory.at(at * on.block()), io), 0)?;
    }
    same("a queue there is not", admin(on, DELETE_SUBMISSION, 0x1234)?, (1, 0x01))?;
    same("the completion queue first", admin(on, DELETE_COMPLETION, id)?, (1, 0x0c))?;
    same("the submission queue", admin(on, DELETE_SUBMISSION, id)?, Io::DONE)?;
    require(ios.iter().all(|io| io.ran() == 0), || "a read ended outside a poll of its pair".into())?;
    for _ in 0..ios.len() {
        require(queue.poll(0) >= 0, || "the pair is refused".into())?;
    }
    require(ios.iter().all(|io| io.ran() == 1 && [Io::DONE, DELETED].contains(&io.status())), || format!("{ios:?}"))?;
    same("the submission queue again", admin(on, DELETE_SUBMISSION, id)?, (1, 0x01))?;
    same("the completion queue", admin(on, DELETE_COMPLETION, id)?, Io::DONE)?;
    queue.free();
    let next = on.queue(32, 32)?;
    same("the next pair's number", next.id(), id)?;
    same("its read", next.read_now(0, 1, memory.at(0))?, Io::DONE)
}

/// A reset ends what was out, aborted, in the next call on each pair: a poll, or a read. On the
/// bus the pair goes on by itself; over TCP it answers `-ENXIO`, and is connected again.
pub(super) fn reset<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let spdk = &on.bench.spdk;
    // Each has room for six at the drive, so some of sixteen wait.
    let (polled, read) = (on.queue(8, 16)?, on.queue(8, 16)?);
    let memory = on.memory(on.block())?;
    let (first, second) = (<[Io; 16]>::default(), <[Io; 16]>::default());
    for (queue, ios) in [(&polled, &first), (&read, &second)] {
        for io in ios {
            same("a read is taken", queue.read(0, 1, memory.at(0), io), 0)?;
        }
    }
    // SAFETY: an attached controller, and its one thread.
    same("the reset", unsafe { spdk.spdk_nvme_ctrlr_reset(on.ctrlr.as_ptr()) }, 0)?;
    require(first.iter().chain(&second).all(|io| io.ran() == 0), || "a read ended inside the reset".into())?;
    // SAFETY: as above.
    let failed = unsafe { spdk.spdk_nvme_ctrlr_is_failed(on.ctrlr.as_ptr()) };
    // SAFETY: as above.
    let why = unsafe { spdk.spdk_nvme_ctrlr_get_admin_qp_failure_reason(on.ctrlr.as_ptr()) };
    same("the controller after it", (failed, why), (false, reason::NONE))?;
    // SAFETY: as above.
    same("its namespace", unsafe { spdk.spdk_nvme_ctrlr_get_ns(on.ctrlr.as_ptr(), 1) }, on.ns)?;

    let bus = on.is_on_the_bus();
    let refused = if bus { 0 } else { -libc::ENXIO };
    same("the pair that is polled", polled.poll(0), refused)?;
    let io = Io::default();
    let code = read.read(0, 1, memory.at(0), &io);
    same("the pair that is read from, with no request free", code, -libc::ENOMEM)?;
    require(second.iter().all(|io| io.ran() == 0), || "a refused read ran the aborts".into())?;
    same("that pair, polled", read.poll(0), refused)?;
    for ios in [&first, &second] {
        let aborted = |at: usize, io: &Io| io.ran() == 1 && io.status() == if bus && at < 6 { ABORTED } else { DELETED };
        require(ios.iter().enumerate().all(|(at, io)| aborted(at, io)), || format!("{ios:?}"))?;
    }
    for queue in [&polled, &read] {
        if !bus {
            same("the pair's failure", queue.failure(), reason::LOCAL)?;
            same("a read before it is connected", queue.read(0, 1, memory.at(0), &io), -libc::ENXIO)?;
        }
        let code = on.bench.poll(PATIENCE, || {
            let code = queue.reconnect();
            (code != -libc::EAGAIN).then_some(code)
        });
        same("connected again", code, Some(0))?;
        same("the pair's failure then", queue.failure(), reason::NONE)?;
        same("a read", queue.read_now(0, 1, memory.at(0))?, Io::DONE)?;
    }

    // The driver forgot over TCP which numbers its pairs have: the target refuses the next one.
    same("a new pair beside them", on.try_queue(&on.pair_options()).map(|new| new.id()), bus.then_some(3))?;
    drop((polled, read));

    // With room for one more request, the read itself runs the aborts.
    let roomy = on.queue(8, 16)?;
    let (out, late) = (Io::default(), Io::default());
    same("a read is taken", roomy.read(0, 1, memory.at(0), &out), 0)?;
    // SAFETY: as above.
    same("the second reset", unsafe { spdk.spdk_nvme_ctrlr_reset(on.ctrlr.as_ptr()) }, 0)?;
    same("reconnected before it knows", roomy.reconnect(), 0)?;
    same("a read then", (roomy.read(0, 1, memory.at(0), &late), out.ran()), (refused, 1))?;
    if bus {
        roomy.until("it", || late.ran() > 0)?;
        same("its end", late.status(), Io::DONE)?;
    }
    Ok(())
}

/// The first step of a reset in steps: the admin queue is closed, and nothing is failed. Such a
/// controller is only detached.
pub(crate) fn disconnect<A: Armed>(on: Attached<'_, '_, A>) -> Result<(), Stop> {
    let (spdk, c) = (&on.bench.spdk, on.ctrlr.as_ptr());
    // SAFETY: an attached controller with no pair, and its one thread.
    let close = || unsafe { spdk.spdk_nvme_ctrlr_disconnect(c) };
    let closed = (close(), close());
    // SAFETY: as above.
    let reset = unsafe { spdk.spdk_nvme_ctrlr_reset(c) };
    // SAFETY: as above.
    let failed = unsafe { spdk.spdk_nvme_ctrlr_is_failed(c) };
    // SAFETY: as above.
    let why = unsafe { spdk.spdk_nvme_ctrlr_get_admin_qp_failure_reason(c) };
    let pair = on.try_queue(&on.pair_options()).is_some();
    let detached = on.detach();
    same("a disconnect, another, and a reset", (closed, reset), ((0, -libc::EBUSY), 0))?;
    same("the controller after it", (failed, why, pair), (false, reason::LOCAL, false))?;
    detached
}

/// A controller that is gone: each command ends once, aborted, every call is refused, and what
/// the program has is still freed.
pub(crate) fn gone<A: Armed>(on: Attached<'_, '_, A>) -> Result<(), Stop> {
    let judged = lost(&on);
    let detached = on.detach();
    judged.and(detached)
}

fn lost<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let (spdk, c) = (&on.bench.spdk, on.ctrlr.as_ptr());
    let queue = on.queue(8, 16)?;
    let memory = on.memory(on.block())?;
    if !on.bench.armed.provoke(&on.rig.name, GONE) {
        return Err(Stop::Absent("nothing here can take the controller away".into()));
    }
    let ios: [Io; 16] = Default::default();
    for io in &ios {
        same("a read is taken", queue.read(0, 1, memory.at(0), io), 0)?;
    }
    let bus = on.is_on_the_bus();
    let admin = |within| {
        on.bench.poll(within, || {
            // SAFETY: an attached controller, and its one thread.
            let code = unsafe { spdk.spdk_nvme_ctrlr_process_admin_completions(c) };
            (code < 0).then_some(code)
        })
    };
    if bus {
        // A drive off the bus says nothing to a pair: the admin queue finds it.
        same("a poll", queue.poll(0), 0)?;
        same("the admin queue", admin(PATIENCE), Some(-libc::ENXIO))?;
    }
    let polled = on.bench.poll(PATIENCE, || {
        let code = queue.poll(0);
        (code < 0).then_some(code)
    });
    same("the pair", polled, Some(-libc::ENXIO))?;
    let aborted = |io: &Io| io.ran() == 1 && [ABORTED, DELETED].contains(&io.status());
    require(ios.iter().all(aborted), || format!("{ios:?}"))?;
    let late = Io::default();
    same("a read then", (queue.read(0, 1, memory.at(0), &late), late.ran()), (-libc::ENXIO, 0))?;
    same("the admin queue", admin(PATIENCE), Some(-libc::ENXIO))?;
    // SAFETY: as above.
    same("a reset", unsafe { spdk.spdk_nvme_ctrlr_reset(c) }, if bus { -libc::ENXIO } else { -1 })?;
    // SAFETY: as above.
    same("a failed controller", unsafe { spdk.spdk_nvme_ctrlr_is_failed(c) }, true)?;
    same("a reconnect", queue.reconnect(), if bus { -libc::ENODEV } else { -libc::ENXIO })?;
    require(on.try_queue(&on.pair_options()).is_none(), || "a new pair".into())?;
    if !bus {
        require(connect(on.bench, &on.trid).is_some_and(|again| again == on.ctrlr), || {
            "an attach while it is still attached is another".into()
        })?;
        // SAFETY: attached twice, and the first stays.
        same("its detach", unsafe { spdk.spdk_nvme_detach(c) }, 0)?;
    }
    Ok(())
}
