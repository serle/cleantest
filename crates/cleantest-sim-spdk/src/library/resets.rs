//! The admin queue, a controller's resets, and how the driver learns that a controller is gone.

use core::ffi::{c_int, c_void};
use std::mem;

use cleantest_sim::provider::{Provider, fake};
use devlib_spdk as spdk;
use devlib_spdk::abi::{spdk_nvme_cmd, spdk_nvme_cmd_cb, spdk_nvme_cpl, spdk_nvme_ctrlr, spdk_nvme_qp_failure_reason as reason, spdk_nvme_qpair};

use super::{
    BARE, Refused, code,
    drives::{Callback, Context, Stage, Transport, controller, pair},
    held,
    pairs::{self, ENXIO},
};
use crate::drive::{Admin, NvmeDrive, Status};

const EAGAIN: Refused = code(libc::EAGAIN);
const EBUSY: Refused = code(libc::EBUSY);
const ENODEV: Refused = code(libc::ENODEV);

/// Tells the program how an admin command of its ended.
fn end(e: &Provider<'_>, cid: u16, callback: Callback, status: Status, from_drive: bool) {
    let cpl = spdk_nvme_cpl {
        cid,
        status_raw: status.bits(false) | u16::from(from_drive),
        ..spdk_nvme_cpl::default()
    };
    // SAFETY: the program's callback for this command, called once, on the thread that polls.
    e.call_program::<spdk::spdk_nvme_ctrlr_cmd_admin_raw, _>(|| unsafe { (callback.function)(callback.context.0, &raw const cpl) });
}

/// Aborts every admin command that is out.
fn abort(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr) {
    let found = controller(e, ctrlr, |c| (mem::take(&mut c.admin), c.identity.transport));
    let Some((out, transport)) = found else { return };
    let status = match transport {
        Transport::Bus => Status::ABORTED,
        Transport::Tcp => Status::QUEUE_GONE,
    };
    for (cid, callback) in out {
        end(e, cid, callback, status, false);
    }
}

/// The numbers of a controller's pairs.
fn pairs_of(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr) -> Vec<usize> {
    held(e, |l| l.drives.pairs.iter().filter(|(_, p)| p.controller == ctrlr.addr()).map(|(number, _)| *number).collect())
}

/// The first half of a reset: the admin queue is closed.
fn disconnect(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr) -> Result<(), Refused> {
    controller(e, ctrlr, |c| {
        if c.resetting {
            return Err(EBUSY);
        }
        if c.removed {
            return Err(ENXIO);
        }
        (c.resetting, c.failed, c.admin_failure) = (true, false, reason::LOCAL);
        Ok(())
    })
    .unwrap_or(Err(ENXIO))
}

/// Resets the controller and waits until it is ready. Over TCP its pairs are failed, for the
/// program to poll and connect again; on the bus they are made anew here, and what they held is
/// aborted by the next call on each.
#[fake(entry = spdk::spdk_nvme_ctrlr_reset, on = ctrlr)]
pub(super) extern "C" fn spdk_nvme_ctrlr_reset(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr) -> Result<c_int, Refused> {
    match disconnect(e, ctrlr) {
        Err(EBUSY) => return Ok(0),
        other => other?,
    }
    let pairs = pairs_of(e, ctrlr);
    for number in &pairs {
        let _ = pairs::peek(e, *number, |p| p.failure = reason::LOCAL);
    }
    abort(e, ctrlr);
    let (card, transport) = controller(e, ctrlr, |c| (c.card, c.identity.transport)).ok_or(ENXIO)?;
    let back = e.card(card, NvmeDrive::reset);
    let _ = controller(e, ctrlr, |c| {
        (c.resetting, c.failed) = (false, !back);
        if back {
            c.admin_failure = reason::NONE;
            if transport == Transport::Tcp {
                c.taken.clear();
            }
        }
    });
    if !back {
        return Err(BARE);
    }
    if transport == Transport::Bus {
        for number in pairs {
            pairs::connect(e, number)?;
            let _ = pairs::peek(e, number, |p| p.remade = true);
        }
    }
    Ok(0)
}

/// Closes the admin queue, as the first step of a reset the program makes in steps.
#[fake(entry = spdk::spdk_nvme_ctrlr_disconnect, on = ctrlr)]
pub(super) extern "C" fn spdk_nvme_ctrlr_disconnect(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr) -> Result<c_int, Refused> {
    disconnect(e, ctrlr)?;
    let card = controller(e, ctrlr, |c| c.card).ok_or(ENXIO)?;
    e.card(card, |d, out| d.drop_queues(out.caller(), out));
    Ok(0)
}

/// Connects a pair again that was disconnected, and knows it.
#[fake(entry = spdk::spdk_nvme_ctrlr_reconnect_io_qpair, on = qpair)]
pub(super) extern "C" fn spdk_nvme_ctrlr_reconnect_io_qpair(e: &Provider<'_>, qpair: *mut spdk_nvme_qpair) -> Result<c_int, Refused> {
    let (of, stage) = pair(e, qpair, |p| (p.controller, p.stage)).ok_or(ENXIO)?;
    let (removed, resetting, failed) = held(e, |l| l.drives.controllers.get(&of).map(|c| (c.removed, c.resetting, c.failed))).ok_or(ENXIO)?;
    if removed {
        return Err(ENODEV);
    }
    if resetting {
        return Err(EAGAIN);
    }
    if failed {
        return Err(ENXIO);
    }
    if stage != Stage::Disconnected {
        return Ok(0);
    }
    if pairs::connect(e, qpair.addr()).is_err() {
        pairs::abort_waiting(e, qpair.addr());
        return Err(EAGAIN);
    }
    Ok(0)
}

#[fake(entry = spdk::spdk_nvme_ctrlr_get_admin_qp_failure_reason, on = ctrlr)]
pub(super) extern "C" fn spdk_nvme_ctrlr_get_admin_qp_failure_reason(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr) -> reason {
    controller(e, ctrlr, |c| c.admin_failure).unwrap_or(reason::NONE)
}

#[fake(entry = spdk::spdk_nvme_ctrlr_is_failed, on = ctrlr)]
pub(super) extern "C" fn spdk_nvme_ctrlr_is_failed(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr) -> bool {
    controller(e, ctrlr, |c| c.failed).unwrap_or(true)
}

/// Sends an admin command as the program wrote it: the deletes of a pair's two queues.
#[fake(entry = spdk::spdk_nvme_ctrlr_cmd_admin_raw, on = ctrlr)]
pub(super) unsafe extern "C" fn spdk_nvme_ctrlr_cmd_admin_raw(
    e: &Provider<'_>,
    ctrlr: *mut spdk_nvme_ctrlr,
    cmd: *mut spdk_nvme_cmd,
    buf: *mut c_void,
    len: u32,
    cb_fn: spdk_nvme_cmd_cb,
    cb_arg: *mut c_void,
) -> Result<c_int, Refused> {
    let _ = (buf, len);
    // SAFETY: a command of the caller's, read during the call.
    let cmd = unsafe { cmd.read() };
    let (card, transport, down) = controller(e, ctrlr, |c| (c.card, c.identity.transport, c.failed || c.resetting)).ok_or(ENXIO)?;
    if down {
        return Err(ENXIO);
    }
    let queue = held(e, |l| {
        l.drives
            .pairs
            .values()
            .find(|p| p.controller == ctrlr.addr() && u32::from(p.id) == cmd.cdw10 & 0xffff)
            .and_then(|p| p.queue)
    });
    // The low byte is the opcode.
    let admin = match (transport, cmd.opc_bits & 0xff) {
        (Transport::Bus, 0x00) => Admin::DeleteSubmission(queue),
        (Transport::Bus, 0x04) => Admin::DeleteCompletion(queue),
        // Over a fabric a queue is a connection, which no command deletes.
        (Transport::Tcp, 0x00 | 0x04) => Admin::Unknown,
        // The specification keeps these for later.
        (_, 0x7a..=0x7b) => Admin::Unknown,
        (_, opcode) => {
            e.fail(format!("admin command {opcode:#04x} is not simulated"));
            Admin::Unknown
        }
    };
    let cid = controller(e, ctrlr, |c| {
        c.last_admin = c.last_admin.wrapping_add(1);
        let callback = Callback {
            function: cb_fn,
            context: Context(cb_arg),
        };
        c.admin.insert(c.last_admin, callback);
        c.last_admin
    });
    let cid = cid.ok_or(ENXIO)?;
    e.card(card, |d, out| d.submit_admin(cid, admin, out));
    Ok(0)
}

/// Polls the admin queue: the program's own commands end here, and the driver learns here that a
/// controller is gone.
#[fake(entry = spdk::spdk_nvme_ctrlr_process_admin_completions, on = ctrlr)]
pub(super) extern "C" fn spdk_nvme_ctrlr_process_admin_completions(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr) -> Result<i32, Refused> {
    let (card, down) = controller(e, ctrlr, |c| (c.card, c.failed || c.resetting)).ok_or(ENXIO)?;
    if down {
        abort(e, ctrlr);
        return Err(ENXIO);
    }
    if e.card(card, |d, _| d.is_gone()) {
        gone(e, ctrlr);
        return Err(ENXIO);
    }
    let mut count = 0;
    while let Some(answer) = e.card(card, |d, out| d.take_admin(out.caller())) {
        let Some(callback) = controller(e, ctrlr, |c| c.admin.remove(&answer.cid)).flatten() else {
            continue;
        };
        end(e, answer.cid, callback, answer.status, true);
        count += 1;
    }
    if count == 0 {
        e.nothing_yet();
    }
    Ok(count)
}

/// The controller answers nothing any more: it is failed, and one that left the bus is lost.
fn gone(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr) {
    let tell = controller(e, ctrlr, |c| {
        c.failed = true;
        c.removed = c.identity.transport == Transport::Bus;
        c.on_removal.filter(|_| c.removed)
    });
    if let Some((on_removal, context)) = tell.flatten() {
        // SAFETY: the program's callback, given what SPDK gives it.
        e.call_program::<spdk::spdk_nvme_probe, _>(|| unsafe { on_removal(context.0, ctrlr) });
    }
    abort(e, ctrlr);
}
