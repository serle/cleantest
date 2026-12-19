//! Queue pairs: their options, how much they hold, and how they go.

use core::{cell::Cell, ffi::c_void, ptr, time::Duration};

use cleantest_conformance::{Armed, Stop};
use devlib_spdk::abi;
use worldports::{Clock as _, World as _};

use crate::conformance::{
    attached::{Attached, Io, PATIENCE},
    bench::{require, same},
    tables::Library,
};

/// What a pair takes after, and what no pair can be.
pub(super) fn options<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let plain = on.pair_options();
    same("the size", plain.opts_size, 80)?;
    require((2..=256).contains(&plain.io_queue_size) && plain.io_queue_requests == 512, || {
        format!("{} entries and {} requests", plain.io_queue_size, plain.io_queue_requests)
    })?;
    let mut wrong = plain;
    wrong.qprio = abi::spdk_nvme_qprio::HIGH;
    require(on.try_queue(&wrong).is_none(), || "a pair before others, where the controller takes turns".into())?;
    if !on.is_on_the_bus() {
        wrong = plain;
        wrong.io_queue_size = 1;
        require(on.try_queue(&wrong).is_none(), || "a pair of one entry".into())?;
    }
    // The lowest number that is free, each time.
    let (one, two) = (on.queue(16, 16)?, on.queue(16, 16)?);
    same("the numbers", (one.id(), two.id()), (1, 2))?;
    drop(one);
    same("a number given back", on.queue(16, 16)?.id(), 1)?;
    // SAFETY: a pair that is not freed.
    let reason = unsafe { on.bench.spdk.spdk_nvme_qpair_get_failure_reason(two.pair.as_ptr()) };
    same("a failure", reason, abi::spdk_nvme_qp_failure_reason::NONE)
}

/// A pair takes as many requests as it has room for, answers no more of them than it is asked to
/// in one poll, and has room again.
pub(super) fn full<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let queue = on.queue(8, 16)?;
    let memory = on.memory(16 * on.block())?;
    same("a poll of an idle pair", queue.poll(0), 0)?;
    let ios: [Io; 17] = Default::default();
    for (at, io) in ios[..16].iter().enumerate() {
        same("a read is taken", queue.read(at as u64, 1, memory.at(at * on.block()), io), 0)?;
    }
    same("one too many", queue.read(0, 1, memory.at(0), &ios[16]), -libc::ENOMEM)?;
    same("what it holds", queue.held(), 16)?;
    require(ios.iter().all(|io| io.ran() == 0), || "a callback outside a poll".into())?;
    // Long enough that more have ended than a poll is asked for.
    let clock = on.bench.world().clock();
    clock.sleep_by(clock.now() + Duration::from_millis(20));
    let count = || ios.iter().map(Io::ran).sum::<u32>();
    let ended = on.bench.poll(PATIENCE, || {
        let before = count();
        let got = queue.poll(3);
        let ran = count() - before;
        (!(0..=3).contains(&got) || got.cast_unsigned() != ran || count() == 16).then_some((got, ran))
    });
    let (got, ran) = ended.ok_or_else(|| Stop::Failed(format!("{} of 16 reads ended", count())))?;
    require((0..=3).contains(&got) && got.cast_unsigned() == ran, || format!("a poll for 3 answered {got}, and {ran} callbacks ran"))?;
    require(ios[..16].iter().all(|io| io.ran() == 1 && io.status() == Io::DONE) && ios[16].ran() == 0, || format!("{ios:?}"))?;
    same("what it holds then", queue.held(), 0)?;
    same("room again", queue.read_now(0, 1, memory.at(0))?, Io::DONE)
}

/// How often the program was told of a slow command.
#[derive(Default)]
struct Told {
    times: Cell<u32>,
    pair: Cell<*mut abi::spdk_nvme_qpair>,
}

/// # Safety
///
/// `told` is a [`Told`] that lives.
unsafe extern "C" fn slow(told: *mut c_void, _: *mut abi::spdk_nvme_ctrlr, pair: *mut abi::spdk_nvme_qpair, _: u16) {
    // SAFETY: by the contract.
    let told = unsafe { &*told.cast::<Told>() };
    told.times.set(told.times.get() + 1);
    told.pair.set(pair);
}

/// A command that takes too long is told of, at most once, and ends well all the same.
pub(super) fn timeouts<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let (spdk, c) = (&on.bench.spdk, on.ctrlr.as_ptr());
    let queue = on.queue(16, 64)?;
    let memory = on.memory(8 * 4096)?;
    let told = Told::default();
    let watched = 8;
    // SAFETY: `told` outlives the registration, which ends below.
    unsafe { spdk.spdk_nvme_ctrlr_register_timeout_callback(c, 1, 0, Some(slow), ptr::from_ref(&told).cast_mut().cast()) };
    let ios: [Io; 8] = Default::default();
    let mut ended = Ok(0);
    for (at, io) in ios.iter().enumerate() {
        ended = ended.and(same("a read is taken", queue.read(0, 1, memory.at(at * 4096), io), 0).map(|()| 0));
    }
    let ended = ended.and_then(|_| queue.until("the reads", || ios.iter().all(|io| io.ran() > 0)));
    // SAFETY: no callback: none is called from here on.
    unsafe { spdk.spdk_nvme_ctrlr_register_timeout_callback(c, 0, 0, None, ptr::null_mut()) };
    ended?;
    let times = told.times.get();
    require((1..=watched).contains(&times), || format!("told {times} times of {watched} reads, each longer than 1 us"))?;
    same("the pair it was told of", told.pair.get(), queue.pair.as_ptr())?;
    require(ios.iter().all(|io| io.status() == Io::DONE), || format!("{ios:?}"))?;
    same("a read nobody times", queue.read_now(0, 1, memory.at(0))?, Io::DONE)?;
    same("what was told since", told.times.get(), times)
}

/// A pair freed with reads out ends each of them once, before the free returns: done, or aborted.
pub(super) fn free_with_reads_out<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let queue = on.queue(16, 32)?;
    let memory = on.memory(32 * on.block())?;
    let ios: [Io; 32] = core::array::from_fn(|_| Io::default());
    for (at, io) in ios.iter().enumerate() {
        same("a read is taken", queue.read(0, 1, memory.at(at * on.block()), io), 0)?;
    }
    queue.free();
    let aborted = [
        abi::spdk_nvme_generic_command_status_code::ABORTED_BY_REQUEST,
        abi::spdk_nvme_generic_command_status_code::ABORTED_SQ_DELETION,
    ];
    let right = |io: &Io| io.ran() == 1 && io.status().0 == 0 && (io.status() == Io::DONE || aborted.iter().any(|code| code.0 == u32::from(io.status().1)));
    require(ios.iter().all(right), || format!("{ios:?}"))?;
    if !on.is_on_the_bus() {
        require(ios.iter().all(|io| io.status() != Io::DONE), || "a read ended well over a connection that was closed unread".into())?;
    }
    same("the next pair's read", on.queue(16, 16)?.read_now(0, 1, memory.at(0))?, Io::DONE)
}

/// What a callback that frees its own pair is given.
struct Frees<'a, A: Armed> {
    spdk: &'a Library<A::World>,
    pair: *mut abi::spdk_nvme_qpair,
    ran: Cell<u32>,
}

/// # Safety
///
/// `frees` is a [`Frees`] that lives, for the pair whose callback this is.
unsafe extern "C" fn free_it<A: Armed>(frees: *mut c_void, _: *const abi::spdk_nvme_cpl) {
    // SAFETY: by the contract.
    let frees = unsafe { &*frees.cast::<Frees<'_, A>>() };
    frees.ran.set(frees.ran.get() + 1);
    if frees.ran.get() == 1 {
        // SAFETY: the pair, freed this once; inside its own poll the free waits for its end.
        unsafe { frees.spdk.spdk_nvme_ctrlr_free_io_qpair(frees.pair) };
    }
}

/// A callback may free its own pair: the poll it runs in ends first, and the other read of the
/// pair ends as well, once.
pub(super) fn free_in_a_callback<A: Armed>(on: &Attached<'_, '_, A>) -> Result<(), Stop> {
    let spdk = &on.bench.spdk;
    let memory = on.memory(2 * on.block())?;
    let mut opts = on.pair_options();
    (opts.io_queue_size, opts.io_queue_requests) = (16, 16);
    // SAFETY: an attached controller, and options of the size beside them.
    let pair = unsafe { spdk.spdk_nvme_ctrlr_alloc_io_qpair(on.ctrlr.as_ptr(), &raw const opts, size_of::<abi::spdk_nvme_io_qpair_opts>()) };
    require(!pair.is_null(), || "no queue pair".into())?;
    let frees: Frees<'_, A> = Frees { spdk, pair, ran: Cell::new(0) };
    for at in 0..2 {
        // SAFETY: the buffer and `frees` live until both reads have ended.
        let code = unsafe { spdk.spdk_nvme_ns_cmd_read(on.ns, pair, memory.at(at * on.block()), 0, 1, free_it::<A>, ptr::from_ref(&frees).cast_mut().cast(), 0) };
        same("a read is taken", code, 0)?;
    }
    let polled = on.bench.poll(PATIENCE, || {
        // SAFETY: the pair is freed inside the poll whose callback ran, and not polled after it.
        let got = unsafe { spdk.spdk_nvme_qpair_process_completions(pair, 1) };
        (got != 0).then_some(got)
    });
    same("the poll", polled, Some(1))?;
    same("the callbacks", frees.ran.get(), 2)?;
    same("its number", on.queue(16, 16)?.id(), 1)
}
