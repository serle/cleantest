//! Reads, writes and flushes, from the program's call to the drive.

use core::{
    ffi::{c_int, c_void},
    ptr,
};

use cleantest_sim::provider::{Provider, fake};
use devlib_spdk as spdk;
use devlib_spdk::abi::{spdk_nvme_cmd_cb, spdk_nvme_ns, spdk_nvme_ns_cmd_ext_io_opts, spdk_nvme_qpair};
use worldports::Clock as _;

use super::{
    BARE, EINVAL, Refused, code,
    domains::{self, Within},
    drives::{Callback, Context, End, Out, Request, Stage, Tells, Transport, Whole, handle, namespace, namespace_of, pair},
    held, host, memory,
    pairs::{self, ENXIO},
};
use crate::drive::{Buffer, Command, NvmeDrive, Operation, Status};

const ENOMEM: Refused = code(libc::ENOMEM);

/// The flags a command may have.
const FLAGS: u32 = 0xffff_0003;

/// What a program asks of a pair.
struct Asked {
    ns: *mut spdk_nvme_ns,
    qpair: *mut spdk_nvme_qpair,
    operation: Operation,
    payload: *mut c_void,
    within: Option<Within>,
    lba: u64,
    count: u32,
    tells: Tells,
}

/// Hands a command to the pair: to the drive where there is a place, else it waits for one.
fn submit(e: &Provider<'_>, asked: &Asked) -> Result<c_int, Refused> {
    let (of, longest, requests) = namespace(e, asked.ns, |number, c| (number, c.facts.transfer / c.facts.block_size, c.requests)).ok_or(ENXIO)?;
    let number = asked.qpair.addr();
    let (its, most, has) = pair(e, asked.qpair, |p| (p.controller, p.most, p.held())).ok_or(ENXIO)?;
    if its != of {
        e.fail("a command on a queue pair of one controller, for a namespace of another");
        return Err(ENXIO);
    }
    let moves = asked.operation != Operation::Flush;
    if moves && asked.count == 0 {
        e.fail("a command of no blocks: the drive would take the count for 65,536");
        return Err(EINVAL);
    }
    let parts = if moves { asked.count.div_ceil(longest) as usize } else { 1 };
    let needs = if parts > 1 { parts + 1 } else { 1 };
    if has + needs > most {
        // Measured by what the controller's pairs hold by themselves, not by this one.
        return Err(if parts > 1 && parts >= requests as usize { EINVAL } else { ENOMEM });
    }
    let enabled = pairs::is_enabled(e, number);
    let failed = held(e, |l| l.drives.controllers.get(&of).is_none_or(|c| c.failed));
    if failed || !enabled {
        return Err(ENXIO);
    }
    let request = |lba, count, at: usize, end| Request {
        operation: asked.operation,
        lba,
        count,
        payload: Context(asked.payload.wrapping_byte_add(at)),
        within: asked.within,
        end,
    };
    if parts == 1 {
        let sent = send(e, number, request(asked.lba, asked.count, 0, End::Whole(asked.tells)));
        return if sent { Ok(0) } else { Err(BARE) };
    }
    let block = namespace(e, asked.ns, |_, c| c.facts.block_size).ok_or(ENXIO)?;
    let whole = pair(e, asked.qpair, |p| {
        p.next_whole += 1;
        let whole = Whole {
            operation: asked.operation,
            left: parts,
            status: Status::DONE,
            tells: asked.tells,
        };
        p.wholes.insert(p.next_whole, whole);
        p.next_whole
    });
    let whole = whole.ok_or(ENXIO)?;
    let (mut done, mut sent) = (0, 0);
    while done < asked.count {
        let count = longest.min(asked.count - done);
        let at = done as usize * block as usize;
        if !send(e, number, request(asked.lba.wrapping_add(done.into()), count, at, End::Part(whole))) {
            return cut_short(e, number, whole, sent);
        }
        (done, sent) = (done + count, sent + 1);
    }
    Ok(0)
}

/// A command whose part could not be sent: refused if it was the first, and else failed once the
/// `sent` parts before it have ended.
fn cut_short(e: &Provider<'_>, number: usize, whole: u64, sent: usize) -> Result<c_int, Refused> {
    pairs::peek(e, number, |p| {
        if sent == 0 {
            p.wholes.remove(&whole);
        } else if let Some(whole) = p.wholes.get_mut(&whole) {
            (whole.left, whole.status) = (sent, Status::INTERNAL);
        }
    });
    if sent == 0 { Err(BARE) } else { Ok(0) }
}

/// Sends a request, behind those that wait already: whether it could.
fn send(e: &Provider<'_>, number: usize, request: Request) -> bool {
    let waits = held(e, |l| {
        let p = l.drives.pairs.get_mut(&number)?;
        let waits = !p.waiting.is_empty() || p.out.len() >= p.depth;
        if waits {
            p.waiting.push_back(request);
        }
        Some(waits)
    });
    waits != Some(false) || start(e, number, request)
}

/// Sends what waits, as far as there are places.
pub(super) fn send_waiting(e: &Provider<'_>, number: usize) {
    loop {
        let next = held(e, |l| {
            let p = l.drives.pairs.get_mut(&number)?;
            if p.stage == Stage::Enabled && p.out.len() < p.depth { p.waiting.pop_front() } else { None }
        });
        let Some(request) = next else { return };
        if !start(e, number, request) {
            pairs::end_unsent(e, number, request);
        }
    }
}

/// Gives a request to the drive: `false` where its memory domain does not translate its buffer.
fn start(e: &Provider<'_>, number: usize, request: Request) -> bool {
    let found = held(e, |l| {
        let p = l.drives.pairs.get(&number)?;
        let of = l.drives.controllers.get(&p.controller)?;
        Some((p.queue?, p.free_cid(), of.identity.transport, of.facts.block_size, of.timeouts))
    });
    let Some((queue, cid, transport, block, timeouts)) = found else { return true };
    let (at, len) = (request.payload.0.cast::<u8>(), request.count as usize * block as usize);
    let buffer = match (request.operation, transport) {
        (Operation::Flush, _) | (Operation::Read, Transport::Tcp) => Some(Buffer::NONE),
        (Operation::Write, Transport::Tcp) => {
            let Some(at) = domains::in_host(e, request.within, at.cast(), len) else { return false };
            // SAFETY: the program lent it to this command until the command ends.
            Some(Buffer::Sent(unsafe { host::read(e, at.cast(), len) }))
        }
        (_, Transport::Bus) => memory::pieces(e, at.addr(), len).map(Buffer::Reached),
    };
    let now = e.clock().now();
    let out = Out {
        cid,
        request,
        since: timeouts.map(|_| now),
        told: false,
        unreachable: buffer.is_none(),
    };
    held(e, |l| {
        if let Some(p) = l.drives.pairs.get_mut(&number) {
            p.out.push(out);
        }
    });
    let Some(buffer) = buffer else { return true };
    let command = Command {
        cid,
        operation: request.operation,
        lba: request.lba,
        count: request.count,
        buffer,
    };
    pairs::drive(e, number, |d, out| {
        if let Some(timeouts) = timeouts {
            NvmeDrive::look_at(now + timeouts.after, out);
        }
        d.submit(queue, command, out);
    });
    true
}

#[fake(entry = spdk::spdk_nvme_ns_cmd_read, on = qpair)]
pub(super) unsafe extern "C" fn spdk_nvme_ns_cmd_read(
    e: &Provider<'_>,
    ns: *mut spdk_nvme_ns,
    qpair: *mut spdk_nvme_qpair,
    payload: *mut c_void,
    lba: u64,
    lba_count: u32,
    cb_fn: spdk_nvme_cmd_cb,
    cb_arg: *mut c_void,
    io_flags: u32,
) -> Result<c_int, Refused> {
    moves(e, Operation::Read, (ns, qpair), payload, (lba, lba_count), (cb_fn, cb_arg), (io_flags, None))
}

#[fake(entry = spdk::spdk_nvme_ns_cmd_write, on = qpair)]
pub(super) unsafe extern "C" fn spdk_nvme_ns_cmd_write(
    e: &Provider<'_>,
    ns: *mut spdk_nvme_ns,
    qpair: *mut spdk_nvme_qpair,
    payload: *mut c_void,
    lba: u64,
    lba_count: u32,
    cb_fn: spdk_nvme_cmd_cb,
    cb_arg: *mut c_void,
    io_flags: u32,
) -> Result<c_int, Refused> {
    moves(e, Operation::Write, (ns, qpair), payload, (lba, lba_count), (cb_fn, cb_arg), (io_flags, None))
}

/// A command of the block-device layer's on a controller's namespace, told of by `number`.
pub(super) fn for_blocks(e: &Provider<'_>, operation: Operation, (controller, pair): (usize, usize), payload: *mut c_void, (lba, count): (u64, u32), number: usize) -> Result<c_int, Refused> {
    let asked = Asked {
        ns: namespace_of(controller),
        qpair: handle(pair),
        operation,
        payload,
        within: None,
        lba: if operation == Operation::Flush { 0 } else { lba },
        count,
        tells: Tells::Blocks(number),
    };
    submit(e, &asked)
}

type On = (*mut spdk_nvme_ns, *mut spdk_nvme_qpair);

fn moves(
    e: &Provider<'_>,
    operation: Operation,
    (ns, qpair): On,
    payload: *mut c_void,
    (lba, count): (u64, u32),
    (function, context): (spdk_nvme_cmd_cb, *mut c_void),
    (flags, within): (u32, Option<Within>),
) -> Result<c_int, Refused> {
    if flags & !FLAGS != 0 {
        return Err(EINVAL);
    }
    let callback = Callback { function, context: Context(context) };
    submit(
        e,
        &Asked {
            ns,
            qpair,
            operation,
            payload,
            within,
            lba,
            count,
            tells: Tells::Program(callback),
        },
    )
}

#[fake(entry = spdk::spdk_nvme_ns_cmd_flush, on = qpair)]
pub(super) unsafe extern "C" fn spdk_nvme_ns_cmd_flush(e: &Provider<'_>, ns: *mut spdk_nvme_ns, qpair: *mut spdk_nvme_qpair, cb_fn: spdk_nvme_cmd_cb, cb_arg: *mut c_void) -> Result<c_int, Refused> {
    moves(e, Operation::Flush, (ns, qpair), ptr::null_mut(), (0, 0), (cb_fn, cb_arg), (0, None))
}

/// What a command's options say: its flags, and the domain its buffer is in.
///
/// # Safety
///
/// `opts` is valid for a read of the size it says.
unsafe fn read_options(e: &Provider<'_>, opts: *mut spdk_nvme_ns_cmd_ext_io_opts) -> Result<(u32, Option<Within>), Refused> {
    let mut whole = spdk_nvme_ns_cmd_ext_io_opts::sized();
    // SAFETY: by the contract; the size is its first field.
    let size = unsafe { opts.cast::<usize>().read() }.min(whole.size);
    // SAFETY: by the contract, and no more than there is room for.
    unsafe { ptr::copy_nonoverlapping(opts.cast::<u8>(), (&raw mut whole).cast::<u8>(), size) };
    if !whole.accel_sequence.is_null() {
        return Err(EINVAL);
    }
    if !whole.metadata.is_null() {
        e.fail("no simulated namespace has metadata");
    }
    let within = (!whole.memory_domain.is_null()).then_some(Within {
        domain: Context(whole.memory_domain.cast()),
        context: Context(whole.memory_domain_ctx),
    });
    Ok((whole.io_flags, within))
}

#[fake(entry = spdk::spdk_nvme_ns_cmd_read_ext, on = qpair)]
pub(super) unsafe extern "C" fn spdk_nvme_ns_cmd_read_ext(
    e: &Provider<'_>,
    ns: *mut spdk_nvme_ns,
    qpair: *mut spdk_nvme_qpair,
    payload: *mut c_void,
    lba: u64,
    lba_count: u32,
    cb_fn: spdk_nvme_cmd_cb,
    cb_arg: *mut c_void,
    opts: *mut spdk_nvme_ns_cmd_ext_io_opts,
) -> Result<c_int, Refused> {
    // SAFETY: the options are the caller's, valid until the command has ended.
    let asked = unsafe { read_options(e, opts) }?;
    moves(e, Operation::Read, (ns, qpair), payload, (lba, lba_count), (cb_fn, cb_arg), asked)
}

#[fake(entry = spdk::spdk_nvme_ns_cmd_write_ext, on = qpair)]
pub(super) unsafe extern "C" fn spdk_nvme_ns_cmd_write_ext(
    e: &Provider<'_>,
    ns: *mut spdk_nvme_ns,
    qpair: *mut spdk_nvme_qpair,
    payload: *mut c_void,
    lba: u64,
    lba_count: u32,
    cb_fn: spdk_nvme_cmd_cb,
    cb_arg: *mut c_void,
    opts: *mut spdk_nvme_ns_cmd_ext_io_opts,
) -> Result<c_int, Refused> {
    // SAFETY: the options are the caller's, valid until the command has ended.
    let asked = unsafe { read_options(e, opts) }?;
    moves(e, Operation::Write, (ns, qpair), payload, (lba, lba_count), (cb_fn, cb_arg), asked)
}
