//! SPDK's threads, the subsystems, and the block-device layer over memory, nothing and a drive.

use core::{
    cell::{Cell, RefCell, UnsafeCell},
    ffi::c_void,
    mem, ptr,
};

use cleantest_conformance::{Armed, Stop};
use devlib_spdk::{Dma, DmaSpec, abi, abi::spdk_bdev_io_type as io_type};

use crate::conformance::{
    bench::{require, same},
    rig::Controller,
    stage::{Ended, Events, REQUESTS, Stage, Told, stopped},
};

const WELL: (bool, i32, i32) = (true, 0, 0);

fn bdevs(entries: &str) -> String {
    format!(r#"{{"subsystems":[{{"subsystem":"bdev","config":[{entries}]}}]}}"#)
}

fn memory<A: Armed>(on: &Stage<'_, '_, A>, len: usize) -> Result<Dma<A::World>, Stop> {
    let spec = DmaSpec { len, align: 4096, node: None };
    // SAFETY: the env layer is started, and the cases leave the memory alone while it is lent.
    unsafe { Dma::new(on.spdk(), spec) }.map_err(|e| Stop::Failed(format!("memory: {}", e.error())))
}

/// What a message says, and where.
struct Line<'a> {
    number: u32,
    said: &'a RefCell<Vec<u32>>,
}

unsafe extern "C" fn say(context: *mut c_void) {
    // SAFETY: every message of `threads` passes a `Line` that outlives the polls.
    let line = unsafe { &*context.cast::<Line<'_>>() };
    line.said.borrow_mut().push(line.number);
}

/// A message runs in a later poll of its thread, in the order sent, eight at the most in one poll.
/// A thread told to exit has exited after a poll that finds nothing left.
pub(super) fn threads<A: Armed>(on: &Stage<'_, '_, A>) -> Result<(), Stop> {
    let spdk = on.spdk();
    on.settle()?;
    // SAFETY: a thread with no name, for any core.
    let other = unsafe { spdk.spdk_thread_create(ptr::null(), ptr::null()) };
    require(!other.is_null(), || "no second thread".into())?;
    let said = RefCell::new(Vec::new());
    let lines: Vec<_> = (0..12).map(|number| Line { number, said: &said }).collect();
    for line in &lines {
        // SAFETY: the thread is live, and the line outlives the polls below.
        same("a message", unsafe { spdk.spdk_thread_send_msg(other, say, ptr::from_ref(line).cast_mut().cast()) }, 0)?;
    }
    same("before a poll", said.borrow().len(), 0)?;
    // SAFETY: the thread is live, and this OS thread alone polls it.
    let poll = |most| unsafe { spdk.spdk_thread_poll(other, most, 0) };
    for (most, so_far) in [(3, 3), (0, 11), (100, 12)] {
        same("a poll, and what had run by then", (poll(most), said.borrow().len()), (1, so_far))?;
    }
    same("a poll of nothing", poll(0), 0)?;
    require(said.borrow().iter().copied().eq(0..12), || format!("out of order: {:?}", said.borrow()))?;
    // SAFETY: nothing is asked of a thread.
    same("the current thread, after another's polls", unsafe { spdk.spdk_get_thread() }, on.thread)?;

    // SAFETY: both threads are live.
    unsafe { spdk.spdk_set_thread(other) };
    // SAFETY: the thread is the current one.
    same("told to exit", unsafe { spdk.spdk_thread_exit(other) }, 0)?;
    // SAFETY: the thread is live.
    let exited = || unsafe { spdk.spdk_thread_is_exited(other) };
    let before = exited();
    poll(0);
    same("exited, before a poll and after", (before, exited()), (false, true))?;
    // SAFETY: it has exited.
    unsafe { spdk.spdk_thread_destroy(other) };
    // SAFETY: nothing is asked of a thread.
    same("the current thread, once it is destroyed", unsafe { spdk.spdk_get_thread() }, ptr::null_mut())?;
    // SAFETY: the suite's own thread is live.
    unsafe { spdk.spdk_set_thread(on.thread) };
    Ok(())
}

/// A text that is none is refused inside the call; a method that fails ends the load or does not,
/// as asked; one that belongs to the start is skipped without a word.
pub(super) fn configuration<A: Armed>(on: &Stage<'_, '_, A>) -> Result<(), Stop> {
    for text in ["{", "[]", r#"{"subsystems":3}"#] {
        let answer = Told::default();
        on.begin_load(text, true, &answer);
        same(text, answer.get(), Some(-libc::EINVAL))?;
    }
    let events = Events::default();
    same("the bdev of the start-up text", on.try_open(c"Early", false, &events).err(), Some(-libc::ENODEV))?;
    same("a text of nothing", on.load("{}", true)?, 0)?;
    let made = r#"{"method":"bdev_malloc_create","params":{"name":"Memory","num_blocks":32768,"block_size":512}},
        {"method":"bdev_malloc_create","params":{"name":"Cut","num_blocks":1024,"block_size":512,"optimal_io_boundary":8}},
        {"method":"bdev_null_create","params":{"name":"Nothing","num_blocks":1024,"block_size":4096}}"#;
    same("three bdevs", on.load(&bdevs(made), true)?, 0)?;
    let odd = r#"{"method":"bdev_malloc_create","params":{"name":"Odd","num_blocks":64,"block_size":500}}"#;
    let again = r#"{"method":"bdev_null_create","params":{"name":"Memory","num_blocks":64,"block_size":512}}"#;
    let late = r#"{"method":"bdev_set_options","params":{"bdev_io_pool_size":1,"bdev_io_cache_size":1}}"#;
    let spare = |name: &str| format!(r#"{{"method":"bdev_null_create","params":{{"name":"{name}","num_blocks":64,"block_size":512}}}}"#);
    same("a block size that is none", on.load(&bdevs(&format!("{odd},{}", spare("One"))), true)?, -libc::EINVAL)?;
    same("a name that is taken", on.load(&bdevs(again), true)?, -libc::EINVAL)?;
    same("a failure that does not end it", on.load(&bdevs(&format!("{odd},{}", spare("Two"))), false)?, 0)?;
    same("options after the start", on.load(&bdevs(late), true)?, 0)?;
    same("the bdev behind the failure that ended it", on.try_open(c"One", false, &events).err(), Some(-libc::ENODEV))?;
    let two = on.try_open(c"Two", false, &events).map_err(|code| Stop::Failed(format!("the one behind the other: {code}")))?;
    on.close(two);
    Ok(())
}

pub(super) fn facts<A: Armed>(on: &Stage<'_, '_, A>) -> Result<(), Stop> {
    let events = Events::default();
    let rest = [io_type::RESET, io_type::WRITE_ZEROES, io_type::ABORT, io_type::UNMAP, io_type::COMPARE, io_type::NVME_IO];
    for (name, wanted, takes) in [
        (c"Memory", (512, 32768, 1, true), [true, true, true, true, false, false]),
        (c"Nothing", (4096, 1024, 1, false), [true, true, true, false, false, false]),
    ] {
        let open = on.open(name, false, &events)?;
        let (spdk, bdev) = (on.spdk(), open.bdev());
        // SAFETY: the descriptor holds the bdev open, here and below.
        let block = unsafe { spdk.spdk_bdev_get_block_size(bdev) };
        // SAFETY: as above.
        let blocks = unsafe { spdk.spdk_bdev_get_num_blocks(bdev) };
        // SAFETY: as above.
        let align = unsafe { spdk.spdk_bdev_get_buf_align(bdev) };
        // SAFETY: as above.
        let cache = unsafe { spdk.spdk_bdev_has_write_cache(bdev) };
        same("a block, how many, the alignment, a write cache", (block, blocks, align, cache), wanted)?;
        // SAFETY: as above.
        let supports = |kind| unsafe { spdk.spdk_bdev_io_type_supported(bdev, kind) };
        same("reads and writes", (supports(io_type::READ), supports(io_type::WRITE)), (true, true))?;
        same("a flush", supports(io_type::FLUSH), name == c"Memory")?;
        same("the other kinds", rest.map(supports), takes)?;
    }
    Ok(())
}

/// What a submit and an open refuse, and in which order.
pub(super) fn refusals<A: Armed>(on: &Stage<'_, '_, A>) -> Result<(), Stop> {
    let (spdk, events) = (on.spdk(), Events::default());
    same("a name that is none", on.try_open(c"Nobody", true, &events).err(), Some(-libc::ENODEV))?;

    let mut buffer = memory(on, 4096)?;
    let at = buffer.as_mut_ptr();
    let request = Ended::default();
    for name in [c"Memory", c"Nothing"] {
        let (reader, writer) = (on.open(name, false, &events)?, on.open(name, true, &events)?);
        // SAFETY: the descriptor holds the bdev open.
        let blocks = unsafe { spdk.spdk_bdev_get_num_blocks(reader.bdev()) };
        for past in [(blocks, 1), (blocks - 1, 2), (u64::MAX, 2)] {
            same("a read past the end", reader.read(past, at, &request), -libc::EINVAL)?;
            same(
                "a write past the end",
                (reader.write(past, at, &request), writer.write(past, at, &request)),
                (-libc::EBADF, -libc::EINVAL),
            )?;
            let flushes = (reader.flush(past, &request), writer.flush(past, &request));
            same("a flush past the end", flushes, (-libc::EBADF, if name == c"Memory" { -libc::EINVAL } else { -libc::ENOTSUP }))?;
        }
    }
    on.settle()?;
    same("no callback", request.ran.get(), 0)
}

/// What is written is read back, each request's callback in a later poll and never in its submit.
pub(super) fn moves<A: Armed>(on: &Stage<'_, '_, A>) -> Result<(), Stop> {
    let events = Events::default();
    let (mut out, mut back) = (memory(on, 32 * 512)?, memory(on, 32 * 512)?);
    for (at, byte) in out.as_mut_slice().iter_mut().enumerate() {
        *byte = u8::try_from(at % 251).expect("small");
    }
    // The second cuts a request at each eighth block.
    for name in [c"Memory", c"Cut"] {
        let open = on.open(name, true, &events)?;
        back.as_mut_slice().fill(0xa5);
        let (write, flush, read) = (Ended::default(), Ended::default(), Ended::default());
        same("a write", (open.write((4, 32), out.as_mut_ptr(), &write), write.ran.get()), (0, 0))?;
        same("its end", on.finish(&write)?, WELL)?;
        same("a flush", (open.flush((0, 1024), &flush), flush.ran.get()), (0, 0))?;
        same("its end", on.finish(&flush)?, WELL)?;
        same("a read", (open.read((4, 32), back.as_mut_ptr(), &read), read.ran.get()), (0, 0))?;
        same("its end", on.finish(&read)?, WELL)?;
        require(back.as_slice() == out.as_slice(), || format!("{name:?} gives other bytes back"))?;
        let beside = Ended::default();
        same("a read of the blocks beside", open.read((0, 4), back.as_mut_ptr(), &beside), 0)?;
        same("its end", on.finish(&beside)?, WELL)?;
        require(back.as_slice()[..4 * 512].iter().all(|b| *b == 0), || "a block beside was written".into())?;
    }
    let nothing = on.open(c"Nothing", true, &events)?;
    back.as_mut_slice().fill(0xa5);
    let (write, read) = (Ended::default(), Ended::default());
    same("a write into nothing", nothing.write((0, 4), out.as_mut_ptr(), &write), 0)?;
    same("its end", on.finish(&write)?, WELL)?;
    same("a read of nothing", nothing.read((0, 4), back.as_mut_ptr(), &read), 0)?;
    same("its end", on.finish(&read)?, WELL)?;
    require(back.as_slice().iter().all(|b| *b == 0xa5), || "a read of nothing wrote into its buffer".into())
}

unsafe extern "C" fn counted(context: *mut c_void) {
    // SAFETY: every entry passes a `Cell` that outlives it.
    let count = unsafe { &*context.cast::<Cell<u32>>() };
    count.set(count.get() + 1);
}

/// The layer runs out of requests, its own and those for the parts of one that is cut. Who waits
/// is called inside the call that frees one.
pub(super) fn runs_out<A: Armed>(on: &Stage<'_, '_, A>) -> Result<(), Stop> {
    let events = Events::default();
    let mut buffer = memory(on, 32 * 512)?;
    let at = buffer.as_mut_ptr();
    on.settle()?;
    // Cut in five: three take all sixteen, the last with two of its parts still to come.
    for (name, span, most) in [(c"Cut", (4, 32), 3), (c"Memory", (0, 8), REQUESTS)] {
        let open = on.open(name, false, &events)?;
        let requests: Vec<_> = (0..=REQUESTS).map(|_| Ended::default()).collect();
        let taken = requests.iter().take_while(|request| open.read(span, at, request) == 0).count();
        same("how many are taken", taken, most)?;
        same("one more", open.read(span, at, &requests[REQUESTS]), -libc::ENOMEM)?;
        same("none inside a submit", requests.iter().map(|r| r.ran.get()).sum::<u32>(), 0)?;

        let waited = Cell::new(0);
        let mut entry = abi::spdk_bdev_io_wait_entry::default();
        entry.cb_fn = Some(counted);
        entry.cb_arg = ptr::from_ref(&waited).cast_mut().cast();
        let entry = UnsafeCell::new(entry);
        // SAFETY: the entry stays where it is until it was called; the channel is this thread's.
        let wait = || unsafe { on.spdk().spdk_bdev_queue_io_wait(open.bdev(), open.channel, entry.get()) };
        same("an entry for another bdev", wait(), -libc::EINVAL)?;
        // SAFETY: the case's own entry, which nobody has yet.
        unsafe { (*entry.get()).bdev = open.bdev() };
        if name == c"Memory" {
            same("an entry that waits", wait(), 0)?;
            on.until("every read", || requests[..taken].iter().all(|r| r.ran.get() == 1))?;
            same("with none freed", waited.get(), 0)?;
        }
        for request in &requests[..taken] {
            same("a read's end", on.finish(request)?, WELL)?;
        }
        same("how often it was called", waited.get(), u32::from(name == c"Memory"))?;
        same("an entry while there are requests", wait(), -libc::EINVAL)?;
    }
    Ok(())
}

/// A thread has one channel to a bdev, counted; another thread's put of it does nothing.
pub(super) fn channels<A: Armed>(on: &Stage<'_, '_, A>) -> Result<(), Stop> {
    let (spdk, events) = (on.spdk(), Events::default());
    let mut buffer = memory(on, 512)?;
    let one = on.open(c"Memory", false, &events)?;
    let two = on.open(c"Memory", false, &events)?;
    same("the second descriptor's channel", two.channel, one.channel)?;
    let other = on.open(c"Nothing", false, &events)?;
    require(other.channel != one.channel, || "two bdevs have one channel".into())?;
    // SAFETY: a thread with no name, for any core.
    let stranger = unsafe { spdk.spdk_thread_create(ptr::null(), ptr::null()) };
    // SAFETY: the thread is live.
    unsafe { spdk.spdk_set_thread(stranger) };
    let its = on.channel(one.desc);
    // Not this thread's: told on standard error, and nothing else.
    (0..3).for_each(|_| on.put(one.channel));
    let differs = its != one.channel && !its.is_null();
    // SAFETY: the thread is the current one.
    unsafe { spdk.spdk_thread_exit(stranger) };
    // SAFETY: the thread is live, and this OS thread alone polls it.
    (0..10).for_each(|_| _ = unsafe { spdk.spdk_thread_poll(stranger, 0, 0) });
    // SAFETY: the thread is live.
    let waits = !unsafe { spdk.spdk_thread_is_exited(stranger) };
    on.put(its);
    let mut polls = 0;
    // SAFETY: the thread is live.
    while !unsafe { spdk.spdk_thread_is_exited(stranger) } && polls < 1000 {
        // SAFETY: as above, and this OS thread alone polls it.
        unsafe { spdk.spdk_thread_poll(stranger, 0, 0) };
        polls += 1;
    }
    // SAFETY: it has exited, or the case fails below.
    unsafe { spdk.spdk_thread_destroy(stranger) };
    // SAFETY: the suite's thread is live.
    unsafe { spdk.spdk_set_thread(on.thread) };
    same("another thread's channel is its own, and its exit waits for it", (differs, waits, polls < 1000), (true, true, true))?;
    // Put and got again before the release: the same one, and it works.
    drop(two);
    on.put(one.channel);
    same("got again", on.channel(one.desc), one.channel)?;
    on.settle()?;
    let request = Ended::default();
    same("a read on it", one.read((0, 1), buffer.as_mut_ptr(), &request), 0)?;
    same("its end", on.finish(&request)?, WELL)
}

/// A bdev that is removed tells its descriptors once, opens no more, and goes on working until
/// they are closed.
pub(super) fn removal<A: Armed>(on: &Stage<'_, '_, A>) -> Result<(), Stop> {
    let (events, none) = (Events::default(), Events::default());
    let mut buffer = memory(on, 4096)?;
    let mut open = on.open(c"Nothing", false, &events)?;
    let delete = bdevs(r#"{"method":"bdev_null_delete","params":{"name":"Nothing"}}"#);
    let answer = Told::default();
    on.begin_load(&delete, true, &answer);
    on.until("the event", || events.removals.get() > 0)?;
    // SPDK looks for the method's answer in every poll, so the thread does not rest.
    (0..1000).for_each(|_| _ = on.poll(0));
    same("events, and the answer", (events.removals.get(), events.others.get(), answer.get()), (1, 0, None))?;
    same("an open meanwhile", on.try_open(c"Nothing", false, &none).err(), Some(-libc::ENODEV))?;
    let request = Ended::default();
    same("a read meanwhile", open.read((0, 1), buffer.as_mut_ptr(), &request), 0)?;
    same("its end", on.finish(&request)?, WELL)?;
    on.put(mem::replace(&mut open.channel, ptr::null_mut()));
    (0..1000).for_each(|_| _ = on.poll(0));
    same("the answer, with the channel put and the descriptor open", answer.get(), None)?;
    drop(open);
    on.until("the answer", || answer.get().is_some())?;
    same("the answer", answer.get(), Some(0))?;
    same("removed again", on.load(&delete, true)?, -libc::EINVAL)
}

/// The rig's controller as a bdev of the layer's.
pub(super) fn drive<A: Armed>(on: &Stage<'_, '_, A>, rig: &Controller) -> Result<(), Stop> {
    let params: Vec<_> = rig
        .at
        .split_whitespace()
        .filter_map(|word| word.split_once(':'))
        .map(|(key, value)| format!(r#""{key}":"{value}""#))
        .collect();
    let attach = |name: &str| bdevs(&format!(r#"{{"method":"bdev_nvme_attach_controller","params":{{"name":"{name}",{}}}}}"#, params.join(",")));
    same("the attach", on.load(&attach("Drive"), true)?, 0)?;
    let events = Events::default();
    {
        let open = on.open(c"Driven1", true, &events)?;
        let (spdk, bdev) = (on.spdk(), open.bdev());
        // SAFETY: the descriptor holds the bdev open, here and below.
        let block = unsafe { spdk.spdk_bdev_get_block_size(bdev) };
        // SAFETY: as above.
        let blocks = unsafe { spdk.spdk_bdev_get_num_blocks(bdev) };
        // SAFETY: as above.
        let align = unsafe { spdk.spdk_bdev_get_buf_align(bdev) };
        same("a block, how many, the alignment", (block, blocks, align), (rig.block_size, rig.blocks, 1))?;
        let len = block as usize;
        let (mut whole, mut parts) = (memory(on, 2048 * len)?, memory(on, 2048 * len)?);
        whole.as_mut_slice().fill(0xa5);
        parts.as_mut_slice().fill(0x5a);
        let read = Ended::default();
        // Longer than a drive takes at once.
        same("a long read", (open.read((0, 2048), whole.as_mut_ptr(), &read), read.ran.get()), (0, 0))?;
        same("its end", on.finish(&read)?, WELL)?;
        for part in 0..8_u64 {
            let at = parts.as_mut_ptr().wrapping_byte_add(usize::try_from(part).expect("small") * 256 * len);
            let read = Ended::default();
            same("a part of it", open.read((part * 256, 256), at, &read), 0)?;
            same("its end", on.finish(&read)?, WELL)?;
        }
        require(whole.as_slice() == parts.as_slice(), || "the long read is not its parts".into())?;
        // Sent to no drive: the option for it is not set.
        let flush = Ended::default();
        same("a flush", (open.flush((0, blocks), &flush), flush.ran.get()), (0, 0))?;
        same("its end", on.finish(&flush)?, WELL)?;
        if rig.may_write {
            let (write, back) = (Ended::default(), Ended::default());
            same("a write", open.write((200, 8), parts.as_mut_ptr(), &write), 0)?;
            same("its end", on.finish(&write)?, WELL)?;
            same("the read", open.read((200, 8), whole.as_mut_ptr(), &back), 0)?;
            same("its end", on.finish(&back)?, WELL)?;
            require(whole.as_slice()[..8 * len] == parts.as_slice()[..8 * len], || "other bytes than were written".into())?;
        }
    }
    let detach = bdevs(r#"{"method":"bdev_nvme_detach_controller","params":{"name":"Drive"}}"#);
    same("the detach", on.load(&detach, true)?, 0)?;
    same("the bdev after it", on.try_open(c"Driven1", false, &events).err(), Some(-libc::ENODEV))
}

/// The stop tells an open descriptor, and waits until it is closed. Then the thread exits.
pub(crate) fn stop<A: Armed>(on: &Stage<'_, '_, A>) -> Result<(), Stop> {
    let (spdk, events, answer) = (on.spdk(), Events::default(), Told::default());
    let open = on.open(c"Memory", false, &events)?;
    // SAFETY: the first thread is current, and `answer` outlives the wait for it.
    unsafe { spdk.spdk_subsystem_fini(stopped, answer.context()) };
    on.until("the event", || events.removals.get() > 0)?;
    on.settle()?;
    same("the stop, with a descriptor open", answer.get(), None)?;
    drop(open);
    on.until("the stop", || answer.get().is_some())?;
    // SAFETY: the thread is the current one.
    same("told to exit", unsafe { spdk.spdk_thread_exit(on.thread) }, 0)?;
    // SAFETY: the thread is live.
    on.until("the exit", || unsafe { spdk.spdk_thread_is_exited(on.thread) })?;
    // SAFETY: it has exited.
    unsafe { spdk.spdk_thread_destroy(on.thread) };
    // SAFETY: no other thread is left.
    unsafe { spdk.spdk_thread_lib_fini() };
    Ok(())
}
