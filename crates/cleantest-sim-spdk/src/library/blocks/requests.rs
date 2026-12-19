//! Reads, writes and flushes: queued by the submit, ended in a later poll of the channel's
//! thread, and cut into parts where the bdev wants that. Each, and each part, takes one of the
//! layer's requests until it is freed.

use core::ffi::{c_int, c_void};
use std::collections::VecDeque;

use cleantest_sim::provider::{Provider, fake};
use devlib_spdk as spdk;
use devlib_spdk::abi::{spdk_bdev, spdk_bdev_desc, spdk_bdev_io, spdk_bdev_io_completion_cb, spdk_bdev_io_type, spdk_bdev_io_wait_entry, spdk_io_channel};

use super::devices::{Bdev, Channel, Desc, Kind, desc};
use crate::{
    drive::{Operation, Status},
    library::{
        EINVAL, Library, Refused, code, commands,
        drives::{Context, handle},
        held, host, pairs,
        threads::current,
    },
};

const ENOMEM: Refused = code(libc::ENOMEM);
const EBADF: Refused = code(libc::EBADF);
const ENOTSUP: Refused = code(libc::ENOTSUP);

/// How often a command is sent again that a drive failed for a reason that may pass.
const RETRIES: u32 = 3;

/// The requests a thread keeps for itself, and who waits for one.
#[derive(Clone, Debug)]
pub(in crate::library) struct Cache {
    pub(super) free: usize,
    waiting: VecDeque<Waiter>,
}

impl Cache {
    pub(super) const fn full(count: usize) -> Self {
        Self {
            free: count,
            waiting: VecDeque::new(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Waiter {
    /// The program's entry.
    Program(Context),
    /// A request that is being cut, and has no part out.
    Cut(usize),
}

/// One request, from its submit until it is freed.
#[derive(Clone, Copy, Debug)]
pub(in crate::library) struct Work {
    pub(super) channel: usize,
    operation: Operation,
    buffer: Context,
    lba: u64,
    count: u64,
    tells: Tells,
    /// What is left of one that is cut.
    cut: Option<Cut>,
    retries: u32,
    /// How it ended, once it has.
    pub(super) end: Option<Status>,
}

#[derive(Clone, Copy, Debug)]
enum Tells {
    Program(spdk_bdev_io_completion_cb, Context),
    /// The request it is a part of.
    Whole(usize),
}

/// The blocks not yet sent, and how many parts are out.
#[derive(Clone, Copy, Debug)]
struct Cut {
    next: u64,
    left: u64,
    out: usize,
    status: Status,
}

impl Bdev {
    /// How long the first part of `count` blocks from `lba` is.
    fn part(&self, lba: u64, count: u64) -> u64 {
        let count = self.boundary.map_or(count, |boundary| count.min(boundary - lba % boundary));
        self.longest.filter(|(whole, _)| count > *whole).map_or(count, |(_, part)| count.min(part))
    }
    fn cuts(&self, lba: u64, count: u64) -> bool {
        self.part(lba, count) < count || self.longest.is_some_and(|(whole, _)| count > whole)
    }
}

/// Takes a request for a thread: its own first, then one of the pool's, which those that wait
/// come before.
fn take(l: &mut Library, thread: usize) -> bool {
    let Some(cache) = l.blocks.caches.get_mut(&thread) else { return false };
    let from = if cache.free > 0 { &mut cache.free } else { &mut l.blocks.free };
    if *from == 0 || !cache.waiting.is_empty() {
        return false;
    }
    *from -= 1;
    true
}

/// Gives a request back; whoever waits for one goes on here.
fn give_back(e: &Provider<'_>, thread: usize) {
    let waits = held(e, |l| {
        let most = l.blocks.cache;
        let cache = l.blocks.caches.get_mut(&thread)?;
        let keeps = cache.free < most;
        *(if keeps { &mut cache.free } else { &mut l.blocks.free }) += 1;
        Some(keeps)
    });
    if waits.is_none() {
        e.fail("a request was freed after the thread's last channel was released: its place is gone");
    }
    loop {
        let next = held(e, |l| l.blocks.caches.get_mut(&thread).filter(|c| c.free > 0)?.waiting.pop_front());
        match next {
            None => return,
            Some(Waiter::Cut(whole)) => send_parts(e, whole),
            Some(Waiter::Program(entry)) => {
                // SAFETY: the program keeps the entry where it is until its callback has run.
                let entry = unsafe { entry.0.cast::<spdk_bdev_io_wait_entry>().read() };
                let Some(call) = entry.cb_fn else {
                    e.fail("an entry that waits for a request has no callback: SPDK calls it unchecked");
                    return;
                };
                // SAFETY: the program's callback and its word.
                e.call_program::<spdk::spdk_bdev_queue_io_wait, _>(|| unsafe { call(entry.cb_arg) });
            }
        }
    }
}

type On = (*mut spdk_bdev_desc, *mut spdk_io_channel);

/// Queues a request.
fn submit(e: &Provider<'_>, operation: Operation, (desc, ch): On, buffer: *mut c_void, (lba, count): (u64, u64), tells: (spdk_bdev_io_completion_cb, *mut c_void)) -> Result<c_int, Refused> {
    let Desc { bdev, write, .. } = self::desc(e, desc, |d| *d).ok_or(EINVAL)?;
    let thread = held(e, |l| l.blocks.channels.get(&ch.addr()).filter(|c| c.bdev == bdev).map(|c| c.thread));
    if thread.is_none() || thread != current(e) {
        e.fail("a request goes out on this thread's own channel to the descriptor's bdev");
        return Err(EINVAL);
    }
    if operation != Operation::Read && !write {
        return Err(EBADF);
    }
    let (supported, inside, cuts) = held(e, |l| {
        let b = &l.blocks.bdevs[&bdev];
        let inside = lba.checked_add(count).is_some_and(|end| end <= b.blocks);
        let supported = operation != Operation::Flush || b.kind.takes(spdk_bdev_io_type::FLUSH);
        (supported, inside, operation != Operation::Flush && b.cuts(lba, count))
    });
    if !supported {
        return Err(ENOTSUP);
    }
    if !inside {
        return Err(EINVAL);
    }
    let work = Work {
        channel: ch.addr(),
        operation,
        buffer: Context(buffer),
        lba,
        count,
        tells: Tells::Program(tells.0, Context(tells.1)),
        cut: cuts.then_some(Cut {
            next: lba,
            left: count,
            out: 0,
            status: Status::DONE,
        }),
        retries: 0,
        end: None,
    };
    let number = add(e, work).ok_or(ENOMEM)?;
    if cuts {
        send_parts(e, number);
    } else {
        start(e, number);
    }
    Ok(0)
}

/// Keeps a request under a number of its own: `None` where none is free.
fn add(e: &Provider<'_>, work: Work) -> Option<usize> {
    held(e, |l| {
        let thread = l.blocks.channels.get(&work.channel)?.thread;
        take(l, thread).then(|| {
            let number = l.drives.number();
            l.blocks.work.insert(number, work);
            number
        })
    })
}

/// Sends the parts of a request as far as there are requests for them. Without one, the parts
/// that are out go on with it, or it waits.
fn send_parts(e: &Provider<'_>, whole: usize) {
    loop {
        let next = held(e, |l| {
            let work = *l.blocks.work.get(&whole)?;
            let cut = work.cut.filter(|c| c.left > 0)?;
            let b = &l.blocks.bdevs[&l.blocks.channels.get(&work.channel)?.bdev];
            let count = b.part(cut.next, cut.left);
            let offset = usize::try_from((cut.next - work.lba) * u64::from(b.block)).expect("a buffer's offset fits");
            Some(Work {
                buffer: Context(work.buffer.0.wrapping_byte_add(offset)),
                lba: cut.next,
                count,
                tells: Tells::Whole(whole),
                cut: None,
                ..work
            })
        });
        let Some(part) = next else { return };
        let Some(number) = add(e, part) else {
            held(e, |l| {
                let work = l.blocks.work[&whole];
                let thread = l.blocks.channels[&work.channel].thread;
                if work.cut.is_some_and(|c| c.out == 0)
                    && let Some(cache) = l.blocks.caches.get_mut(&thread)
                {
                    cache.waiting.push_back(Waiter::Cut(whole));
                }
            });
            return;
        };
        held(e, |l| {
            if let Some(cut) = l.blocks.work.get_mut(&whole).and_then(|w| w.cut.as_mut()) {
                (cut.next, cut.left, cut.out) = (cut.next + part.count, cut.left - part.count, cut.out + 1);
            }
        });
        start(e, number);
    }
}

/// Runs `f` on a request's channel.
fn on_channel(e: &Provider<'_>, number: usize, f: impl FnOnce(&mut Channel)) {
    held(e, |l| {
        let channel = l.blocks.work[&number].channel;
        l.blocks.channels.get_mut(&channel).map(f)
    });
}

/// Hands a request to what the bdev is made of. It never ends here.
fn start(e: &Provider<'_>, number: usize) {
    let (work, pair, block) = held(e, |l| {
        let work = l.blocks.work[&number];
        let channel = &l.blocks.channels[&work.channel];
        (work, channel.pair, l.blocks.bdevs[&channel.bdev].block)
    });
    let at = work.buffer.0.cast::<u8>();
    let len = usize::try_from(work.count * u64::from(block)).expect("a buffer's length fits");
    if let Some(pair) = pair {
        return start_on_a_drive(e, number, &work, pair);
    }
    // SAFETY: lent to this request until its callback.
    let bytes = (work.operation == Operation::Write).then(|| unsafe { host::read(e, at, len) });
    let read = held(e, |l| {
        let bdev = l.blocks.channels[&work.channel].bdev;
        let Some(Bdev { kind: Kind::Memory(media), .. }) = l.blocks.bdevs.get_mut(&bdev) else {
            return None;
        };
        if let Some(bytes) = &bytes {
            media.write(work.lba, bytes);
        }
        let count = u32::try_from(work.count).expect("a bdev of memory is no longer than that");
        (work.operation == Operation::Read).then(|| media.read(work.lba, count))
    });
    if let Some(read) = read {
        // SAFETY: as above.
        unsafe { host::write(e, at, &read) };
    }
    on_channel(e, number, |c| c.ready.push_back((number, Status::DONE)));
}

/// Sends a command to a drive. A flush it needs none of, or is not to be sent, ends by itself.
fn start_on_a_drive(e: &Provider<'_>, number: usize, work: &Work, pair: usize) {
    let (controller, sends) = held(e, |l| {
        let bdev = l.blocks.channels[&work.channel].bdev;
        match l.blocks.bdevs[&bdev].kind {
            Kind::Drive { controller, cache } => (controller, work.operation != Operation::Flush || cache && l.blocks.flushes),
            Kind::Memory(_) | Kind::Null => unreachable!("only a drive's channel has a pair"),
        }
    });
    if !sends {
        return on_channel(e, number, |c| c.ready.push_back((number, Status::DONE)));
    }
    let Ok(count) = u32::try_from(work.count) else {
        return e.fail("a request of more than 4,294,967,295 blocks is not simulated");
    };
    match commands::for_blocks(e, work.operation, (controller, pair), work.buffer.0, (work.lba, count), number) {
        Ok(_) => {}
        Err(ENOMEM) => on_channel(e, number, |c| c.again.push(number)),
        Err(why) => lost(e, why.get()),
    }
}

fn lost(e: &Provider<'_>, why: i32) {
    e.fail(format!(
        "the queue pair of a bdev's channel answers -{why}: how the bdev resets and connects again is not simulated, use the NVMe driver's own calls for that"
    ));
}

/// A drive's command for request `number` has ended. One that failed, and may fare better, is
/// sent again.
pub(in crate::library) fn commanded(e: &Provider<'_>, number: usize, status: Status, do_not_retry: bool) {
    let again = held(e, |l| {
        let work = l.blocks.work.get_mut(&number)?;
        let again = status != Status::DONE && !do_not_retry && status != Status::ABORTED && work.retries < RETRIES;
        work.retries += u32::from(again);
        Some(again)
    });
    match again {
        Some(true) => on_channel(e, number, |c| c.again.push(number)),
        Some(false) => finish(e, number, status),
        None => {}
    }
}

/// Ends a request: the program's callback runs here, or the whole it is a part of goes on.
fn finish(e: &Provider<'_>, number: usize, status: Status) {
    let Some(work) = held(e, |l| {
        let work = l.blocks.work.get_mut(&number)?;
        work.end = Some(status);
        Some(*work)
    }) else {
        return;
    };
    match work.tells {
        Tells::Program(function, context) => {
            // SAFETY: the program's callback, called once, on the thread that submitted.
            let tell = || unsafe { function(handle(number), status == Status::DONE, context.0) };
            match work.operation {
                Operation::Read => e.call_program::<spdk::spdk_bdev_read_blocks, _>(tell),
                Operation::Write => e.call_program::<spdk::spdk_bdev_write_blocks, _>(tell),
                Operation::Flush => e.call_program::<spdk::spdk_bdev_flush_blocks, _>(tell),
            }
        }
        Tells::Whole(whole) => {
            let thread = held(e, |l| {
                l.blocks.work.remove(&number);
                if let Some(cut) = l.blocks.work.get_mut(&whole).and_then(|w| w.cut.as_mut())
                    && status != Status::DONE
                {
                    (cut.left, cut.status) = (0, status);
                }
                l.blocks.channels[&work.channel].thread
            });
            give_back(e, thread);
            let cut = held(e, |l| {
                let cut = l.blocks.work.get_mut(&whole)?.cut.as_mut()?;
                cut.out -= 1;
                Some(*cut)
            });
            match cut {
                Some(Cut { out: 0, left: 0, status, .. }) => finish(e, whole, status),
                Some(Cut { out: 0, .. }) => send_parts(e, whole),
                _ => {}
            }
        }
    }
}

/// One poll of a thread's channels: whether anything ended.
pub(in crate::library) fn poll(e: &Provider<'_>, thread: usize) -> bool {
    let mut worked = false;
    let channels: Vec<usize> = held(e, |l| l.blocks.channels.iter().filter(|(_, c)| c.thread == thread).map(|(number, _)| *number).collect());
    for channel in channels {
        let more = e.random("blocks", |r| r.next_u64());
        let (ready, again, pair) = held(e, |l| {
            let Some(c) = l.blocks.channels.get_mut(&channel) else { return Default::default() };
            // Not all of what has ended need be seen by one poll.
            let most = usize::try_from(more % 8).expect("small") + 1;
            let ready: Vec<_> = c.ready.drain(..most.min(c.ready.len())).collect();
            (ready, core::mem::take(&mut c.again), c.pair)
        });
        worked |= !ready.is_empty();
        ready.into_iter().for_each(|(number, status)| finish(e, number, status));
        again.into_iter().for_each(|number| start(e, number));
        if let Some(pair) = pair {
            match pairs::poll(e, pair, 0) {
                Ok(count) => worked |= count > 0,
                Err(why) => lost(e, why.get()),
            }
        }
    }
    worked
}

#[fake(entry = spdk::spdk_bdev_read_blocks, on = ch)]
pub(in crate::library) extern "C" fn spdk_bdev_read_blocks(
    e: &Provider<'_>,
    desc: *mut spdk_bdev_desc,
    ch: *mut spdk_io_channel,
    buf: *mut c_void,
    offset_blocks: u64,
    num_blocks: u64,
    cb: spdk_bdev_io_completion_cb,
    cb_arg: *mut c_void,
) -> Result<c_int, Refused> {
    submit(e, Operation::Read, (desc, ch), buf, (offset_blocks, num_blocks), (cb, cb_arg))
}

#[fake(entry = spdk::spdk_bdev_write_blocks, on = ch)]
pub(in crate::library) extern "C" fn spdk_bdev_write_blocks(
    e: &Provider<'_>,
    desc: *mut spdk_bdev_desc,
    ch: *mut spdk_io_channel,
    buf: *mut c_void,
    offset_blocks: u64,
    num_blocks: u64,
    cb: spdk_bdev_io_completion_cb,
    cb_arg: *mut c_void,
) -> Result<c_int, Refused> {
    submit(e, Operation::Write, (desc, ch), buf, (offset_blocks, num_blocks), (cb, cb_arg))
}

#[fake(entry = spdk::spdk_bdev_flush_blocks, on = ch)]
pub(in crate::library) extern "C" fn spdk_bdev_flush_blocks(
    e: &Provider<'_>,
    desc: *mut spdk_bdev_desc,
    ch: *mut spdk_io_channel,
    offset_blocks: u64,
    num_blocks: u64,
    cb: spdk_bdev_io_completion_cb,
    cb_arg: *mut c_void,
) -> Result<c_int, Refused> {
    submit(e, Operation::Flush, (desc, ch), core::ptr::null_mut(), (offset_blocks, num_blocks), (cb, cb_arg))
}

#[fake(entry = spdk::spdk_bdev_free_io, on = bdev_io)]
pub(in crate::library) extern "C" fn spdk_bdev_free_io(e: &Provider<'_>, bdev_io: *mut spdk_bdev_io) {
    let thread = held(e, |l| {
        let work = l.blocks.work.get(&bdev_io.addr()).filter(|w| w.end.is_some())?;
        let thread = l.blocks.channels.get(&work.channel).map(|c| c.thread);
        l.blocks.work.remove(&bdev_io.addr());
        Some(thread)
    });
    match thread {
        Some(Some(thread)) => give_back(e, thread),
        Some(None) => e.fail("a request was freed after its channel was released"),
        None => e.fail(format!("{bdev_io:p} is no request that has ended and is not yet freed")),
    }
}

#[fake(entry = spdk::spdk_bdev_io_get_nvme_status, on = bdev_io)]
pub(in crate::library) unsafe extern "C" fn spdk_bdev_io_get_nvme_status(e: &Provider<'_>, bdev_io: *const spdk_bdev_io, cdw0: *mut u32, sct: *mut c_int, sc: *mut c_int) {
    let Some(status) = held(e, |l| l.blocks.work.get(&bdev_io.addr()).and_then(|w| w.end)) else {
        return e.fail(format!("{bdev_io:p} is no request that has ended and is not yet freed"));
    };
    // SAFETY: valid for a write, by the caller's promise.
    unsafe { cdw0.write(0) };
    // SAFETY: as above.
    unsafe { sct.write(status.sct.into()) };
    // SAFETY: as above.
    unsafe { sc.write(status.sc.into()) };
}

/// Lets an entry wait until this thread has a request again: refused where it has one now.
#[fake(entry = spdk::spdk_bdev_queue_io_wait, on = ch)]
pub(in crate::library) unsafe extern "C" fn spdk_bdev_queue_io_wait(e: &Provider<'_>, bdev: *mut spdk_bdev, ch: *mut spdk_io_channel, entry: *mut spdk_bdev_io_wait_entry) -> Result<c_int, Refused> {
    // SAFETY: an entry the caller filled.
    let asked = unsafe { entry.read() };
    if asked.bdev != bdev {
        return Err(EINVAL);
    }
    held(e, |l| {
        let thread = l.blocks.channels.get(&ch.addr()).ok_or(EINVAL)?.thread;
        let cache = l.blocks.caches.get_mut(&thread).filter(|c| c.free == 0).ok_or(EINVAL)?;
        let waiter = Waiter::Program(Context(entry.cast()));
        if asked.dep_unblock {
            cache.waiting.push_front(waiter)
        } else {
            cache.waiting.push_back(waiter)
        }
        Ok(0)
    })
}
