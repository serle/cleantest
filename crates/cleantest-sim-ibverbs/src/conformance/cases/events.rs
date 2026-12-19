//! What a program is woken by: a queue's completion channel, and a device's own events.

use core::ffi::c_void;
use core::mem::{offset_of, size_of};
use core::ptr;
use core::time::Duration;
use std::os::fd::AsRawFd as _;

use cleantest_conformance::{Armed, Stop};
use devlib_ibverbs::Concerns;
use devlib_ibverbs::abi::{ibv_context, ibv_event_type, ibv_wc_status, verbs_context};
use worldports::{Clock as _, Interest, LibraryFd, LoadFlags, Loader as _, Os as _, PollEntry, Readiness, World};

use crate::conformance::cases::traffic::send_recv;
use crate::conformance::link::{End, LinkSpec, PATIENCE, QUIET, require};
use crate::conformance::suite::{Bench, DEVICE_FATAL, PORT_DOWN, PORT_UP};
use crate::conformance::tables::Library;
use crate::exports::EXPORTS;

/// Parks on the side's channel until it is readable or `within` is over; whether it is.
fn readable<W: World>(end: &End<'_, W>, within: Duration) -> Result<bool, Stop> {
    let w = end.side.ops.world();
    // SAFETY: the channel, and so its file, outlives this call.
    let fd = unsafe { LibraryFd::borrow_raw(end.channel_fd().as_raw_fd()) };
    let mut entries = [PollEntry::new(&fd, Interest::READABLE)];
    w.os()
        .poll_by(&mut entries, w.clock().now() + within)
        .map(|ready| ready.is_some())
        .map_err(|e| Stop::Failed(format!("the channel's file is not polled: {e}")))
}

/// Takes the one event of a readable channel and acknowledges it.
fn take<W: World>(verbs: &Library<W>, end: &End<'_, W>) -> Result<(), Stop> {
    let (mut cq, mut context) = (ptr::null_mut(), ptr::null_mut::<c_void>());
    let channel = end.channel.as_ptr();
    // SAFETY: the channel is live and readable, and both places are valid for the write.
    let code = unsafe { verbs.ibv_get_cq_event(channel, &raw mut cq, &raw mut context) };
    require(code == 0 && ptr::eq(cq, end.done.cq().as_ptr()), || {
        format!("ibv_get_cq_event answered {code}, for another queue or none")
    })?;
    // SAFETY: one event of this queue was taken, and is acknowledged once.
    unsafe { verbs.ibv_ack_cq_events(cq, 1) };
    Ok(())
}

fn arm<W: World>(end: &End<'_, W>) -> Result<(), Stop> {
    // SAFETY: the queue is live and the functions are its device's.
    let code = unsafe { end.side.ops.req_notify_cq(end.done.cq().as_ptr(), 0) };
    require(code == 0, || format!("the queue was not armed: {code}"))
}

/// An armed queue tells its channel of the next completion, once; the one after it is told of
/// only when the queue is armed again.
pub(super) fn arm_once<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let link = bench.link(LinkSpec::default())?;
    let (a, b) = (&link.a, &link.b);
    for n in 0..3 {
        a.recv(a.memory.lend(n * 64, 64))?;
    }
    let deliver = || {
        b.send(b.memory.lend(0, 64))?;
        b.expect("a send", ibv_wc_status::SUCCESS).map(drop)
    };
    arm(a)?;
    require(!readable(a, Duration::from_millis(20))?, || "the channel was readable before any completion".into())?;
    deliver()?;
    require(readable(a, PATIENCE)?, || "no event of the first completion".into())?;
    take(&bench.verbs, a)?;
    deliver()?;
    require(!readable(a, QUIET)?, || "a second event of a queue armed once".into())?;
    for _ in 0..2 {
        a.expect("a receive", ibv_wc_status::SUCCESS)?;
    }
    arm(a)?;
    deliver()?;
    require(readable(a, PATIENCE)?, || "no event after the queue was armed again".into())?;
    take(&bench.verbs, a)
}

/// A queue armed while a completion waits in it tells of that one at once. Whether it tells of it
/// again, armed again with nobody having polled, is the provider's.
pub(super) fn arm_over_waiting<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let link = bench.link(LinkSpec::default())?;
    let (a, b) = (&link.a, &link.b);
    a.recv(a.memory.lend(0, 64))?;
    b.send(b.memory.lend(0, 64))?;
    b.expect("a send", ibv_wc_status::SUCCESS)?;
    require(!readable(a, Duration::from_millis(20))?, || "an event of a queue never armed".into())?;
    arm(a)?;
    require(readable(a, PATIENCE)?, || "no event of the completion that waits".into())?;
    take(&bench.verbs, a)?;
    arm(a)?;
    let again = readable(a, QUIET)?;
    let known = bench.measured(|| format!("a completion told of again: {again}"))?.tells_again;
    if again {
        take(&bench.verbs, a)?;
    }
    a.expect("a receive", ibv_wc_status::SUCCESS)?;
    require(again == known, || format!("a completion told of again: {again}"))
}

/// A wait on a channel nothing is told on ends at its deadline, not before.
pub(super) fn blocking_wait<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const WAIT: Duration = Duration::from_millis(50);
    let link = bench.link(LinkSpec::default())?;
    arm(&link.a)?;
    let start = link.a.now();
    let woken = readable(&link.a, WAIT)?;
    let took = link.a.now().saturating_since(start);
    require(!woken && took >= WAIT, || format!("the wait ended in {took:?}, woken: {woken}"))
}

/// A port that goes down says so on its device's file, and a request through it fails as one to
/// a dead peer does; once the port is back, a fresh connection carries traffic.
pub(super) fn port_down<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let link = bench.link(LinkSpec {
        timeout: 8,
        retry_cnt: 1,
        ..LinkSpec::default()
    })?;
    if !bench.armed.provoke(&bench.a.name, PORT_DOWN) {
        return Err(Stop::Owed("the world takes no port down".into()));
    }
    let judged = while_down(bench, &link.a);
    // Whatever was found, the port is not left down.
    require(bench.armed.provoke(&bench.a.name, PORT_UP), || "the port was not brought back".into())?;
    judged?;
    told_of_port(bench, &link.a, ibv_event_type::PORT_ACTIVE)?;
    drop(link);
    // The far port's link may take longer to come back than the near one's event.
    let until = bench.a.ops.world().clock().now() + PATIENCE;
    loop {
        let end = carries(bench);
        let w = bench.a.ops.world();
        if end.is_ok() || w.clock().now() >= until {
            return end;
        }
        w.clock().sleep_by(w.clock().now() + QUIET);
    }
}

/// What a pair whose port is down does with a send.
fn while_down<A: Armed>(bench: &Bench<'_, A>, a: &End<'_, A::World>) -> Result<(), Stop> {
    told_of_port(bench, a, ibv_event_type::PORT_ERR)?;
    a.send(a.memory.lend(0, 64))?;
    let seen = a.completion(Duration::from_secs(1))?.map(|(_, record)| record.wc.status);
    let waits = bench.one_port() && bench.measured(|| format!("{seen:?}"))?.own_port_waits;
    let want = (!waits).then_some(ibv_wc_status::RETRY_EXC_ERR);
    require(seen == want, || format!("a send through a port that is down ended {seen:?}, not {want:?}"))
}

/// Waits for the event `kind` of the side's port. Others may come first: some cards send one of
/// a kind the header does not name.
fn told_of_port<A: Armed>(bench: &Bench<'_, A>, a: &End<'_, A::World>, kind: ibv_event_type) -> Result<(), Stop> {
    let until = a.now() + PATIENCE;
    while let Some(event) = a.event_by(&bench.verbs, until.saturating_since(a.now()))? {
        if (event.kind, event.concerns) == (kind, Concerns::Port(1)) {
            return Ok(());
        }
    }
    Err(Stop::Failed(format!("the port's {kind:?} never came")))
}

/// That one message crosses on a fresh connection.
fn carries<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let link = bench.link(LinkSpec {
        timeout: 8,
        retry_cnt: 1,
        ..LinkSpec::default()
    })?;
    link.b.recv(link.b.memory.lend(0, 64))?;
    link.a.send(link.a.memory.lend(0, 64))?;
    link.a.expect("a send through a port that came back", ibv_wc_status::SUCCESS).map(drop)
}

/// The functions an open context holds are the same before and after traffic: a program may read
/// them once, as it binds them.
pub(super) fn slots_stable<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    // Every word of the structure up to the end of the functions.
    const WORDS: usize = (offset_of!(verbs_context, context) + offset_of!(ibv_context, cmd_fd)) / size_of::<usize>();
    let context = bench.a.pd.device().context().as_ptr();
    // SAFETY: the context is open.
    let marker = unsafe { (*context).abi_compat };
    require(marker.addr() == usize::MAX, || "the context is not the end of a verbs_context".into())?;
    let whole = context.wrapping_byte_sub(offset_of!(verbs_context, context)).cast::<[usize; WORDS]>();
    // SAFETY: the marker says the context sits in a whole, live structure, and any word is one.
    let slots = || unsafe { whole.read() };
    let before = slots();
    send_recv(bench)?;
    let after = slots();
    let moved: Vec<usize> = (0..WORDS).filter(|i| before[*i] != after[*i]).collect();
    require(moved.is_empty(), || format!("words {moved:?} of the context changed"))
}

/// The library's own descriptor may be waited on beside the program's, and a number that names
/// no file is told as one: it is never ready.
pub(super) fn library_fd<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    const EBADF: i32 = 9;
    let link = bench.link(LinkSpec::default())?;
    require(!readable(&link.a, Duration::from_millis(1))?, || "a channel nothing is told on is readable".into())?;
    let w = link.a.side.ops.world();
    // SAFETY: no process has so many files open, so the number borrows none, and the one call it
    // is given to only asks about it.
    let nobodys = unsafe { LibraryFd::borrow_raw(i32::MAX - 1) };
    let mut entries = [PollEntry::new(&nobodys, Interest::READABLE)];
    let answer = w.os().poll_by(&mut entries, w.clock().now() + Duration::from_millis(1));
    let told = match &answer {
        Ok(Some(_)) => entries[0].readiness == Readiness::ERROR,
        Ok(None) => false,
        Err(e) => e.raw_os_error() == Some(EBADF),
    };
    require(told, || format!("a wait on a number that names no file: {answer:?}, {:?}", entries[0]))
}

/// Each function the suite's library offers is found by name at the version the program names,
/// and is the one a lookup with no version finds: an older one of the same name has other types.
pub(super) fn versions<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let loader = bench.armed.world().loader();
    // SAFETY: the suite has the library open already, so nothing is run, and no symbol is called.
    let library = unsafe { loader.open(c"libibverbs.so.1", LoadFlags::standard()) }.map_err(|e| Stop::Environment(format!("libibverbs does not open: {e}")))?;
    let wrong: Vec<String> = EXPORTS
        .iter()
        .filter(|(name, node)| {
            let at = loader.versioned_symbol(library, name, node);
            at.is_none() || at != loader.symbol(library, name)
        })
        .map(|(name, node)| format!("{name:?} at {node:?}"))
        .collect();
    require(wrong.is_empty(), || format!("not the default version: {}", wrong.join(", ")))
}

/// A device that dies says so on its own file, and no completion of it ever comes again: a
/// program that waits for its flushes waits for good.
pub(super) fn device_fatal<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let link = bench.link(LinkSpec::default())?;
    let a = &link.a;
    for n in 0..4 {
        a.recv(a.memory.lend(n * 64, 64))?;
    }
    if !bench.armed.provoke(&bench.a.name, DEVICE_FATAL) {
        return Err(Stop::Owed("the world brings about no device fatal".into()));
    }
    let until = a.now() + PATIENCE;
    while let Some(event) = a.event_by(&bench.verbs, until.saturating_since(a.now()))? {
        if event.kind == ibv_event_type::DEVICE_FATAL {
            return a.expect_none("a dead device completes nothing");
        }
    }
    Err(Stop::Failed("a dead device raised no DEVICE_FATAL".into()))
}
