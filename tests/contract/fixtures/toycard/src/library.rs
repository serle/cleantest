//! libtoycard's fakes: each finds its card and tells it what the C function says.

use core::{
    ffi::{CStr, c_char, c_int, c_void},
    num::NonZeroI32,
    time::Duration,
};
use std::{os::fd::BorrowedFd, slice};

use cleantest_sim::{
    device::Card,
    provider::{LibraryThread, Provider, fake, library_fakes},
};
use libc::EINVAL;
use worldports::prelude::*;

use crate::{
    calls::{self, Connect, CreateQueue, DestroyQueue, Launch, Open, Poll, Post, Serve, Wait},
    card::{HostFunction, ToyNic},
};

library_fakes! {
    /// libtoycard, simulated, with the card it drives.
    name: PROVIDERS,
    "libtoycard.so.1": {
        fakes: [toy_open, toy_create_queue, toy_destroy_queue, toy_connect, toy_post, toy_poll, toy_wait, toy_serve, toy_launch],
    },
    calls: [calls::CALLS],
    cards: [ToyNic],
}

/// The devices a program has open, by number.
#[derive(Clone, Debug, Default)]
struct Opened(Vec<Card<ToyNic>>);

type Answer = Result<c_int, NonZeroI32>;

const INVALID: NonZeroI32 = NonZeroI32::new(EINVAL).expect("not zero");

/// The card behind device `dev`, opened through this library.
#[must_use]
pub fn card_of(e: &Provider<'_>, dev: u64) -> Option<Card<ToyNic>> {
    let at = usize::try_from(dev).ok()?;
    e.state(|o: &mut Opened| o.0.get(at).copied())
}

fn card(e: &Provider<'_>, dev: u64) -> Result<Card<ToyNic>, NonZeroI32> {
    card_of(e, dev).ok_or(INVALID)
}

fn found(yes: bool) -> Answer {
    if yes { Ok(0) } else { Err(INVALID) }
}

/// Opens the device named `name`, whose state file must say it is active.
///
/// # Safety
///
/// `name` is a valid NUL-terminated string.
#[fake(entry = Open)]
pub unsafe extern "C" fn toy_open(e: &Provider<'_>, name: *const c_char) -> Result<c_int, NonZeroI32> {
    // SAFETY: by the function's contract.
    let name = unsafe { CStr::from_ptr(name) }.to_str().map_err(|_| INVALID)?;
    let (_, card) = e.cards::<ToyNic>().into_iter().find(|(n, _)| n == name).ok_or(INVALID)?;
    let state = e.fs().read_to_string(format!("/sys/class/toy/{name}/state")).map_err(|_| INVALID)?;
    if state != "4: ACTIVE\n" {
        return Err(INVALID);
    }
    e.state(|o: &mut Opened| {
        o.0.push(card);
        c_int::try_from(o.0.len() - 1).map_err(|_| INVALID)
    })
}

/// Creates a queue and answers its memory; `events` is an event descriptor, or -1.
///
/// # Safety
///
/// `events` is -1 or an open descriptor.
#[fake(entry = CreateQueue)]
pub unsafe extern "C" fn toy_create_queue(e: &Provider<'_>, dev: u64, queue: u64, events: c_int) -> Result<*mut u64, NonZeroI32> {
    let card = card(e, dev)?;
    let events = if events < 0 {
        None
    } else {
        // SAFETY: not negative, so open, by the function's contract.
        Some(unsafe { BorrowedFd::borrow_raw(events) }.try_clone_to_owned().map_err(|_| INVALID)?)
    };
    let memory = e.memories().map_memory(&format!("toy queue {queue}"), 2 * 4096);
    let at = memory.address().cast().as_ptr();
    e.card(card, |c, _| c.create(queue, memory, events));
    Ok(at)
}

/// Destroys a queue.
#[fake(entry = DestroyQueue, on = queue)]
pub extern "C" fn toy_destroy_queue(e: &Provider<'_>, dev: u64, queue: u64) -> Result<c_int, NonZeroI32> {
    let card = card(e, dev)?;
    found(e.card(card, |c, _| c.destroy(queue)))
}

/// Connects a queue to another device, or to its own.
#[fake(entry = Connect, on = queue)]
pub extern "C" fn toy_connect(e: &Provider<'_>, dev: u64, queue: u64, peer: u64) -> Result<c_int, NonZeroI32> {
    let (card, peer) = (card(e, dev)?, card(e, peer)?);
    found(e.card(card, |c, _| c.connect(queue, peer)))
}

/// Posts `n` values and rings once.
///
/// # Safety
///
/// `values` is valid for `n` reads.
#[fake(entry = Post, on = queue)]
pub unsafe extern "C" fn toy_post(e: &Provider<'_>, dev: u64, queue: u64, values: *const u64, n: usize) -> Result<c_int, NonZeroI32> {
    let card = card(e, dev)?;
    // SAFETY: by the function's contract.
    let values = unsafe { slice::from_raw_parts(values, n) };
    found(e.card(card, |c, _| c.post(queue, values)))
}

/// Takes one completion into `out`: its value, then its status.
///
/// # Safety
///
/// `out` is valid for one write.
unsafe fn take(e: &Provider<'_>, dev: u64, queue: u64, out: *mut [u64; 2]) -> Result<c_int, NonZeroI32> {
    let card = card(e, dev)?;
    let Some(done) = e.card(card, |c, _| c.take(queue)) else { return Ok(0) };
    // SAFETY: by the function's contract.
    unsafe { out.write([done.value, done.status.into()]) };
    Ok(1)
}

/// Takes one completion, if there is one.
///
/// # Safety
///
/// `out` is valid for one write.
#[fake(entry = Poll, on = queue)]
pub unsafe extern "C" fn toy_poll(e: &Provider<'_>, dev: u64, queue: u64, out: *mut [u64; 2]) -> Result<c_int, NonZeroI32> {
    // SAFETY: by the function's contract.
    let took = unsafe { take(e, dev, queue, out) }?;
    if took == 0 {
        e.nothing_yet();
    }
    Ok(took)
}

/// Takes one completion, waiting up to `timeout` nanoseconds of the world's time.
///
/// # Safety
///
/// `out` is valid for one write.
#[fake(entry = Wait, on = queue)]
pub unsafe extern "C" fn toy_wait(e: &Provider<'_>, dev: u64, queue: u64, timeout: u64, out: *mut [u64; 2]) -> Result<c_int, NonZeroI32> {
    let deadline = e.clock().now() + Duration::from_nanos(timeout);
    loop {
        // SAFETY: by the function's contract.
        let took = unsafe { take(e, dev, queue, out) }?;
        let now = e.clock().now();
        if took == 1 || now >= deadline {
            return Ok(took);
        }
        e.clock().sleep_by((now + Duration::from_nanos(100)).min(deadline));
    }
}

/// Starts the program that doubles the first word into the second.
#[fake(entry = Serve)]
pub extern "C" fn toy_serve(e: &Provider<'_>, dev: u64) -> Result<*mut u64, NonZeroI32> {
    let card = card(e, dev)?;
    let memory = e.memories().map_memory("toy words", 4096);
    let at = memory.address().cast().as_ptr();
    e.card(card, |c, out| c.serve(memory, out));
    Ok(at)
}

/// The library's thread that runs the program's functions, started at the first launch.
fn callbacks(e: &Provider<'_>) -> LibraryThread {
    if let Some(thread) = e.state(|t: &mut Option<LibraryThread>| t.clone()) {
        return thread;
    }
    let thread = e.spawn("toy-callbacks", |e| {
        for (_, card) in e.cards::<ToyNic>() {
            while let Some(due) = e.card(card, |c, _| c.take_call()) {
                // SAFETY: by `toy_launch`'s contract the pair may be called from any thread.
                e.call_program::<Launch, _>(|| unsafe { due.call() });
            }
        }
    });
    e.state(|t: &mut Option<LibraryThread>| *t = Some(thread.clone()));
    thread
}

/// Runs `function(argument)` on the library's thread once the card gets to it, `delay`
/// nanoseconds from now.
///
/// # Safety
///
/// `function` may be called with `argument` on any thread until it has returned.
#[fake(entry = Launch)]
pub unsafe extern "C" fn toy_launch(e: &Provider<'_>, dev: u64, delay: u64, function: Option<unsafe extern "C" fn(*mut c_void)>, argument: *mut c_void) -> Result<c_int, NonZeroI32> {
    let card = card(e, dev)?;
    let function = HostFunction::new(function.ok_or(INVALID)?, argument);
    let thread = callbacks(e);
    e.card(card, |c, out| c.launch(function, Duration::from_nanos(delay), thread, out));
    Ok(0)
}
