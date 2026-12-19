//! Queue pairs: made, polled, connected again and freed, and how their commands end.

use core::{
    ffi::{c_int, c_void},
    mem,
    time::Duration,
};
use std::collections::{BTreeMap, VecDeque};

use cleantest_sim::{
    device::Outbox,
    provider::{Provider, fake},
};
use devlib_spdk as spdk;
use devlib_spdk::abi::{spdk_nvme_cpl, spdk_nvme_ctrlr, spdk_nvme_io_qpair_opts, spdk_nvme_qp_failure_reason as reason, spdk_nvme_qpair, spdk_nvme_timeout_cb};
use worldports::Clock as _;

use super::{
    BARE, Refused, blocks, code, commands, domains,
    drives::{Context, End, Out, Pair, Request, Stage, Tells, Timeouts, Transport, controller, handle, pair},
    held, host, options,
};
use crate::drive::{Answer, NvmeDrive, Operation, Status};

pub(super) const ENXIO: Refused = code(libc::ENXIO);

/// How a request ends: in the drive's words, or in the driver's for one it aborts itself.
struct Ending {
    cid: u16,
    status: Status,
    /// The drive wrote it, so its phase bit is set.
    from_drive: bool,
    do_not_retry: bool,
}

impl Ending {
    const fn aborted(cid: u16, status: Status, do_not_retry: bool) -> Self {
        Self {
            cid,
            status,
            from_drive: false,
            do_not_retry,
        }
    }
}

/// Makes a pair and connects it: null without a free queue, or for options no queue can have.
#[fake(entry = spdk::spdk_nvme_ctrlr_alloc_io_qpair, on = ctrlr)]
pub(super) unsafe extern "C" fn spdk_nvme_ctrlr_alloc_io_qpair(
    e: &Provider<'_>,
    ctrlr: *mut spdk_nvme_ctrlr,
    opts: *const spdk_nvme_io_qpair_opts,
    opts_size: usize,
) -> Result<*mut spdk_nvme_qpair, Refused> {
    make(e, ctrlr, opts, opts_size)
}

/// Makes a pair, as above.
pub(super) fn make(e: &Provider<'_>, ctrlr: *mut spdk_nvme_ctrlr, opts: *const spdk_nvme_io_qpair_opts, opts_size: usize) -> Result<*mut spdk_nvme_qpair, Refused> {
    let of = controller(e, ctrlr, |c| (c.entries, c.requests, c.most_pairs, c.failed || c.resetting, c.identity.transport)).ok_or(BARE)?;
    let (entries, requests, most_pairs, failed, transport) = of;
    let defaults = options::pair_defaults(entries, requests, opts_size);
    // SAFETY: null, or valid for a read of the size beside it.
    let opts = unsafe { options::over_defaults(opts, opts_size, defaults) };
    if opts.async_mode || !opts.sq.vaddr.is_null() || !opts.cq.vaddr.is_null() {
        e.fail("a queue pair that connects by itself, or in memory of the program's, is not simulated: leave `async_mode`, `sq` and `cq` as they are");
        return Err(BARE);
    }
    if failed || opts.qprio.0 != 0 || opts.io_queue_size < 2 || opts.io_queue_requests == 0 {
        return Err(BARE);
    }
    let entries = opts.io_queue_size;
    let (depth, batch) = match transport {
        // One entry stays empty.
        Transport::Tcp => (entries - 1, entries - 1),
        // What one poll may answer is kept free.
        Transport::Bus => {
            let batch = (entries / 4).clamp(1, 128);
            (entries - batch, batch)
        }
    };
    let number = held(e, |l| {
        let of = l.drives.controllers.get_mut(&ctrlr.addr())?;
        let id = (1..=most_pairs).find(|id| !of.taken.contains(id))?;
        of.taken.insert(id);
        let made = Pair {
            controller: ctrlr.addr(),
            id,
            queue: None,
            stage: Stage::Disconnected,
            failure: reason::NONE,
            deaf: false,
            depth: depth as usize,
            most: opts.io_queue_requests as usize,
            batch,
            out: Vec::new(),
            waiting: VecDeque::new(),
            wholes: BTreeMap::new(),
            next_whole: 0,
            remade: false,
            polling: false,
            free_after: false,
        };
        let number = l.drives.number();
        l.drives.pairs.insert(number, made);
        Some(number)
    });
    let number = number.ok_or(BARE)?;
    if !opts.create_only && connect(e, number).is_err() {
        forget(e, number);
        return Err(BARE);
    }
    Ok(handle(number))
}

/// Runs `f` on the drive behind a pair.
pub(super) fn drive<R>(e: &Provider<'_>, number: usize, f: impl FnOnce(&mut NvmeDrive, &mut Outbox<'_, NvmeDrive>) -> R) -> R {
    let card = held(e, |l| l.drives.controllers[&l.drives.pairs[&number].controller].card);
    e.card(card, f)
}

/// Takes a pair off its controller's list, its number free again.
fn forget(e: &Provider<'_>, number: usize) {
    held(e, |l| {
        let Some(pair) = l.drives.pairs.remove(&number) else { return };
        if let Some(of) = l.drives.controllers.get_mut(&pair.controller) {
            of.taken.remove(&pair.id);
        }
    });
}

/// Gives a pair queues of its own on the drive, which refuses a number it has in use.
pub(super) fn connect(e: &Provider<'_>, number: usize) -> Result<(), Refused> {
    let twice = held(e, |l| {
        let p = &l.drives.pairs[&number];
        l.drives
            .pairs
            .iter()
            .any(|(at, other)| *at != number && (other.controller, other.id) == (p.controller, p.id) && other.queue.is_some())
    });
    if twice {
        return Err(BARE);
    }
    let queue = drive(e, number, |d, out| (!d.is_gone()).then(|| d.make_queue(out.caller()))).ok_or(BARE)?;
    held(e, |l| {
        if let Some(pair) = l.drives.pairs.get_mut(&number) {
            (pair.queue, pair.stage, pair.failure) = (Some(queue), Stage::Enabled, reason::NONE);
            pair.deaf = false;
        }
    });
    Ok(())
}

/// A pair's fields, where it still is.
pub(super) fn peek<R>(e: &Provider<'_>, number: usize, f: impl FnOnce(&mut Pair) -> R) -> Option<R> {
    held(e, |l| l.drives.pairs.get_mut(&number).map(f))
}

fn transport(e: &Provider<'_>, number: usize) -> Transport {
    held(e, |l| l.drives.controllers[&l.drives.pairs[&number].controller].identity.transport)
}

/// Whom a request's end is told to, and the operation it was: `None` while other parts of a
/// longer one are still out.
fn settle(e: &Provider<'_>, number: usize, request: Request, status: Status) -> Option<(Operation, Tells, Status)> {
    match request.end {
        End::Whole(tells) => Some((request.operation, tells, status)),
        End::Part(of) => peek(e, number, |p| {
            let whole = p.wholes.get_mut(&of)?;
            whole.left -= 1;
            if whole.status == Status::DONE {
                whole.status = status;
            }
            if whole.left > 0 {
                return None;
            }
            p.wholes.remove(&of).map(|w| (w.operation, w.tells, w.status))
        })
        .flatten(),
    }
}

/// Ends a request: its callback runs here, if it was the program's last part.
fn end(e: &Provider<'_>, number: usize, request: Request, ending: &Ending) {
    let Some((operation, tells, status)) = settle(e, number, request, ending.status) else { return };
    let callback = match tells {
        Tells::Program(callback) => callback,
        Tells::Blocks(request) => return blocks::commanded(e, request, status, ending.do_not_retry),
    };
    let sqid = peek(e, number, |p| p.id).unwrap_or_default();
    let cpl = spdk_nvme_cpl {
        sqid,
        cid: ending.cid,
        status_raw: status.bits(ending.do_not_retry) | u16::from(ending.from_drive),
        ..spdk_nvme_cpl::default()
    };
    // SAFETY: the program's callback for this command, called once, on the thread that polls.
    let tell = || unsafe { (callback.function)(callback.context.0, &raw const cpl) };
    match operation {
        Operation::Read => e.call_program::<spdk::spdk_nvme_ns_cmd_read, _>(tell),
        Operation::Write => e.call_program::<spdk::spdk_nvme_ns_cmd_write, _>(tell),
        Operation::Flush => e.call_program::<spdk::spdk_nvme_ns_cmd_flush, _>(tell),
    }
}

/// Ends the request the drive answered, its bytes copied to the program where the wire brought
/// them: whether it did. An answer to a request that ended otherwise is nobody's.
fn answered(e: &Provider<'_>, number: usize, answer: Answer) -> bool {
    let taken = peek(e, number, |p| p.out.iter().position(|o| o.cid == answer.cid).map(|at| p.out.remove(at))).flatten();
    let Some(out) = taken else { return true };
    if !answer.bytes.is_empty() {
        let Some(at) = domains::in_host(e, out.request.within, out.request.payload.0, answer.bytes.len()) else {
            // The driver means to give the connection up once all that is out has ended. This
            // command never does, so the pair only falls silent.
            peek(e, number, |p| {
                p.out.insert(0, out);
                p.deaf = true;
            });
            return false;
        };
        // SAFETY: the program lent the buffer to this command, which ends below.
        unsafe { host::write(e, at.cast(), &answer.bytes) };
    }
    let ending = Ending {
        cid: answer.cid,
        status: answer.status,
        from_drive: true,
        do_not_retry: answer.status != Status::DONE,
    };
    end(e, number, out.request, &ending);
    true
}

/// Ends a request that had waited, and then could not be sent.
pub(super) fn end_unsent(e: &Provider<'_>, number: usize, request: Request) {
    end(e, number, request, &Ending::aborted(0, Status::INTERNAL, true));
}

/// Aborts all that waits for a place.
pub(super) fn abort_waiting(e: &Provider<'_>, number: usize) {
    let waiting = peek(e, number, |p| mem::take(&mut p.waiting)).unwrap_or_default();
    for request in waiting {
        end(e, number, request, &Ending::aborted(0, Status::QUEUE_GONE, false));
    }
}

/// Aborts all that the drive had, oldest first.
fn abort_out(e: &Provider<'_>, number: usize, status: Status, do_not_retry: bool) {
    let out = peek(e, number, |p| mem::take(&mut p.out)).unwrap_or_default();
    for Out { cid, request, .. } in out {
        end(e, number, request, &Ending::aborted(cid, status, do_not_retry));
    }
}

/// Closes a pair's connection: everything it held ends here, aborted.
fn disconnect(e: &Provider<'_>, number: usize) {
    let queue = peek(e, number, |p| {
        p.stage = Stage::Disconnected;
        p.queue.take()
    });
    if let Some(queue) = queue.flatten() {
        drive(e, number, |d, _| d.forget_queue(queue));
    }
    abort_out(e, number, Status::QUEUE_GONE, false);
    abort_waiting(e, number);
}

/// Looks at what happened to a pair since the last call on it, and answers whether it takes
/// commands: a reset's aborts run here, and a pair over TCP notices that it is cut.
pub(super) fn is_enabled(e: &Provider<'_>, number: usize) -> bool {
    let remade = peek(e, number, |p| mem::take(&mut p.remade)).unwrap_or_default();
    if remade {
        abort_waiting(e, number);
        abort_out(e, number, Status::ABORTED, false);
    }
    let Some((stage, failure)) = peek(e, number, |p| (p.stage, p.failure)) else { return false };
    if stage == Stage::Enabled && failure != reason::NONE {
        if transport(e, number) == Transport::Tcp {
            disconnect(e, number);
        }
        return false;
    }
    stage == Stage::Enabled
}

/// Tells the program of each command that has been out too long, once.
fn check_timeouts(e: &Provider<'_>, number: usize) {
    let found = held(e, |l| {
        let of = l.drives.pairs.get(&number)?.controller;
        Some((of, l.drives.controllers.get(&of)?.timeouts?))
    });
    let Some((of, timeouts)) = found else { return };
    let now = e.clock().now();
    let late = peek(e, number, |p| {
        let late = p
            .out
            .iter_mut()
            .filter(|o| o.since.is_some())
            .take_while(|o| o.since.is_some_and(|since| since + timeouts.after <= now));
        late.filter_map(|o| (!mem::replace(&mut o.told, true)).then_some(o.cid)).collect::<Vec<_>>()
    });
    for cid in late.unwrap_or_default() {
        // SAFETY: the program's callback, given what SPDK gives it.
        e.call_program::<spdk::spdk_nvme_ctrlr_register_timeout_callback, _>(|| unsafe { (timeouts.callback)(timeouts.context.0, handle(of), handle(number), cid) });
    }
}

/// Ends the commands whose buffers the driver could not find for the drive.
fn end_unreachable(e: &Provider<'_>, number: usize) {
    let found = peek(e, number, |p| p.out.extract_if(.., |o| o.unreachable).collect::<Vec<_>>());
    for Out { cid, request, .. } in found.unwrap_or_default() {
        end(e, number, request, &Ending::aborted(cid, Status::INVALID_FIELD, true));
    }
}

/// Ends what the drive has answered, at most `most` of it: how many.
fn reap(e: &Provider<'_>, number: usize, most: u32) -> i32 {
    let mut count = 0;
    while count < most {
        let Some(queue) = peek(e, number, |p| p.queue.filter(|_| !p.deaf)).flatten() else { break };
        let Some(answer) = drive(e, number, |d, _| d.take(queue)) else { break };
        count += u32::from(answered(e, number, answer));
    }
    count.cast_signed()
}

/// One poll of a pair, which ends at most `most` commands, or as many as it may for 0.
pub(super) fn poll(e: &Provider<'_>, number: usize, most: u32) -> Result<i32, Refused> {
    let (failed, removed) = held(e, |l| {
        let of = &l.drives.controllers[&l.drives.pairs[&number].controller];
        (of.failed, of.removed)
    });
    if failed {
        if removed {
            let _ = peek(e, number, |p| p.stage = Stage::Disconnected);
            abort_waiting(e, number);
            abort_out(e, number, Status::ABORTED, false);
        }
        return Err(ENXIO);
    }
    if !is_enabled(e, number) {
        return Err(ENXIO);
    }
    let over = transport(e, number);
    if over == Transport::Tcp {
        if drive(e, number, |d, _| d.is_gone()) {
            let _ = peek(e, number, |p| p.failure = reason::UNKNOWN);
            disconnect(e, number);
            return Err(ENXIO);
        }
        check_timeouts(e, number);
    }
    let batch = peek(e, number, |p| p.batch).unwrap_or_default();
    let count = reap(e, number, if most == 0 { batch } else { most.min(batch) });
    if over == Transport::Bus {
        check_timeouts(e, number);
        end_unreachable(e, number);
    }
    commands::send_waiting(e, number);
    Ok(count)
}

/// Ends what the drive has answered: the callbacks run here.
#[fake(entry = spdk::spdk_nvme_qpair_process_completions, on = qpair)]
pub(super) extern "C" fn spdk_nvme_qpair_process_completions(e: &Provider<'_>, qpair: *mut spdk_nvme_qpair, max_completions: u32) -> Result<i32, Refused> {
    let number = qpair.addr();
    let nested = pair(e, qpair, |p| mem::replace(&mut p.polling, true)).ok_or(ENXIO)?;
    let answer = poll(e, number, max_completions);
    if !nested && peek(e, number, |p| mem::replace(&mut p.polling, false) && p.free_after) == Some(true) {
        free(e, number);
    }
    if answer == Ok(0) {
        e.nothing_yet();
    }
    answer
}

/// Frees a pair: everything it held ends here, by the drive's word or aborted.
pub(super) fn free(e: &Provider<'_>, number: usize) {
    let Some((queue, stage)) = peek(e, number, |p| (p.queue, p.stage)) else { return };
    if transport(e, number) == Transport::Tcp {
        if stage == Stage::Enabled {
            disconnect(e, number);
        }
    } else {
        let _ = peek(e, number, |p| p.stage = Stage::Disconnected);
        abort_waiting(e, number);
        let answers = queue.map(|queue| drive(e, number, |d, out| d.delete_queue(queue, out)));
        // A queue that a reset made holds nothing of what was out before it.
        for answer in answers.into_iter().flatten() {
            answered(e, number, answer);
        }
        end_unreachable(e, number);
        abort_out(e, number, Status::ABORTED, true);
    }
    forget(e, number);
}

/// Frees the pair now, or as its poll ends where a callback of its own asks.
#[fake(entry = spdk::spdk_nvme_ctrlr_free_io_qpair, on = qpair)]
pub(super) extern "C" fn spdk_nvme_ctrlr_free_io_qpair(e: &Provider<'_>, qpair: *mut spdk_nvme_qpair) -> c_int {
    if qpair.is_null() {
        return 0;
    }
    let polling = pair(e, qpair, |p| {
        p.free_after = p.polling;
        p.polling
    });
    if polling == Some(false) {
        free(e, qpair.addr());
    }
    0
}

#[fake(entry = spdk::spdk_nvme_qpair_get_id, on = qpair)]
pub(super) extern "C" fn spdk_nvme_qpair_get_id(e: &Provider<'_>, qpair: *mut spdk_nvme_qpair) -> u16 {
    pair(e, qpair, |p| p.id).unwrap_or_default()
}

#[fake(entry = spdk::spdk_nvme_qpair_get_failure_reason, on = qpair)]
pub(super) extern "C" fn spdk_nvme_qpair_get_failure_reason(e: &Provider<'_>, qpair: *mut spdk_nvme_qpair) -> reason {
    pair(e, qpair, |p| p.failure).unwrap_or(reason::NONE)
}

#[fake(entry = spdk::spdk_nvme_qpair_get_num_outstanding_reqs, on = qpair)]
pub(super) extern "C" fn spdk_nvme_qpair_get_num_outstanding_reqs(e: &Provider<'_>, qpair: *mut spdk_nvme_qpair) -> u32 {
    pair(e, qpair, |p| u32::try_from(p.held()).unwrap_or(u32::MAX)).unwrap_or_default()
}

/// Asks to be told, from polls, of commands that take longer than this: none without a callback.
/// Admin commands are not timed.
#[fake(entry = spdk::spdk_nvme_ctrlr_register_timeout_callback, on = ctrlr)]
pub(super) extern "C" fn spdk_nvme_ctrlr_register_timeout_callback(
    e: &Provider<'_>,
    ctrlr: *mut spdk_nvme_ctrlr,
    timeout_io_us: u64,
    timeout_admin_us: u64,
    cb_fn: Option<spdk_nvme_timeout_cb>,
    cb_arg: *mut c_void,
) {
    let _ = timeout_admin_us;
    controller(e, ctrlr, |c| {
        c.timeouts = cb_fn.map(|callback| Timeouts {
            after: Duration::from_micros(timeout_io_us),
            callback,
            context: Context(cb_arg),
        });
    });
}
