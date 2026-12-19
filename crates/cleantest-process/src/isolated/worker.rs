//! The body's run, in the process of its own: a worker of the fork server, or the re-exec'd child.
//! It runs the body under `catch_unwind`, sends the outcome down the ring (a pass, or the panic's
//! text and location: `the SPX book is crossed (at tests/book.rs:12:5)`), and `_exit`s.
//!
//! In a worker the body runs on a thread of its own, named after the test and with libtest's
//! stack size, as libtest would run it: the worker's main thread has the program's 8 MiB stack and
//! no name. The fault handler ([`fault`](super::fault)) goes on that thread. A re-exec'd child is
//! already on libtest's thread, with std's own overflow handler.
//!
//! The location comes from a panic hook that records it and then calls the hook it replaced, so
//! the usual panic message still reaches the output; `catch_unwind`'s payload carries no location.

use core::cell::RefCell;
use std::{
    boxed::Box,
    env, eprintln, format,
    io::{self, Write as _},
    os::fd::AsFd as _,
    panic, str,
    string::{String, ToString},
    thread, thread_local,
    vec::Vec,
};

use forkserver::Worker;

use super::{Entry, TESTS, fault};
use crate::{Record, RingFile, exit_now, panic_text, ring::Producer};

/// The status of a process whose body passed.
const EXIT_PASSED: i32 = 0;
/// The status of a process whose body panicked.
const EXIT_PANICKED: i32 = 101;
/// The status of a process that could not run the body: its entry or its ring was not found, or
/// its thread could not be started.
const EXIT_BROKEN: i32 = 126;

/// The most bytes of panic text the ring carries; a longer text is cut.
const MAX_TEXT: usize = 64 * 1024;

/// A test thread's stack when `RUST_MIN_STACK` names none: std's default, which libtest's test
/// threads take.
const DEFAULT_STACK: usize = 2 * 1024 * 1024;

thread_local! {
    /// Where this thread's last panic was raised, as the hook saw it.
    static PANICKED_AT: RefCell<Option<String>> = const { RefCell::new(None) };
}

/// The fork server's worker for an isolated test: its data is the test's name, its one
/// descriptor the ring.
#[expect(clippy::print_stderr, reason = "the worker's standard error is its output pipe, which the relay shows")]
pub(super) fn worker_main(w: Worker) {
    let entry = str::from_utf8(w.data()).ok().and_then(|name| TESTS.iter().find(|e| e.name == name));
    let fds = w.into_fds();
    let ring = fds.first().map(|fd| RingFile::join_fd(fd.as_fd()));
    drop(fds);
    let (entry, ring) = match (entry, ring) {
        (Some(e), Some(Ok(ring))) => (e, ring),
        (None, _) => {
            eprintln!("cleantest: an isolated worker was sent a test this binary does not hold");
            exit_now(EXIT_BROKEN);
        }
        (_, _) => {
            eprintln!("cleantest: an isolated worker could not map its ring");
            exit_now(EXIT_BROKEN);
        }
    };
    // Never dropped: the worker ends with `_exit`, and the fault handler may write to it until then.
    let ring: &'static RingFile<Producer> = Box::leak(Box::new(ring));
    fault::arm(ring);
    let body = thread::Builder::new().name(entry.name.to_string()).stack_size(test_stack()).spawn(move || {
        if let Err(e) = fault::install_on_this_thread() {
            eprintln!("cleantest: the isolated test's fault handler could not be installed: {e}");
        }
        catch(entry)
    });
    let ran = match body.map(thread::JoinHandle::join) {
        Ok(Ok(ran)) => ran,
        Ok(Err(p)) => Err(panic_text(&*p)),
        Err(e) => {
            eprintln!("cleantest: the isolated test's thread could not be started: {e}");
            exit_now(EXIT_BROKEN);
        }
    };
    finish(ring, ran)
}

/// The stack libtest gives a test thread: `RUST_MIN_STACK` if it names a size, else std's default.
fn test_stack() -> usize {
    env::var("RUST_MIN_STACK").ok().and_then(|s| s.parse().ok()).unwrap_or(DEFAULT_STACK)
}

/// Runs `entry`'s body on this thread, sends its outcome down `ring` and ends the process.
pub(super) fn run_body(entry: &Entry, ring: &RingFile<Producer>) -> ! {
    finish(ring, catch(entry))
}

/// Runs `entry`'s body under `catch_unwind`: `Err` with the panic's text and location.
fn catch(entry: &Entry) -> Result<(), String> {
    let previous = panic::take_hook();
    panic::set_hook(Box::new(move |info| {
        PANICKED_AT.with(|p| *p.borrow_mut() = info.location().map(ToString::to_string));
        previous(info);
    }));
    // The epilogue settles every scenario end parked on this thread inside the catch, before
    // `finish` ends the process with `_exit` (which runs no thread-local destructor): a parked
    // end's failure is the test's own outcome, never lost.
    let (body, epilogue) = (entry.body, entry.epilogue);
    let ran = panic::catch_unwind(move || {
        body();
        epilogue();
    });
    if ran.is_err() {
        // Already failing: what is still parked ends now, its failures printed, never lost.
        let _ = panic::catch_unwind(epilogue);
    }
    ran.map_err(|p| match PANICKED_AT.with(|t| t.borrow_mut().take()) {
        Some(at) => format!("{} (at {at})", panic_text(&*p)),
        None => panic_text(&*p),
    })
}

/// Sends the outcome down `ring` and ends the process.
fn finish(ring: &RingFile<Producer>, ran: Result<(), String>) -> ! {
    // `print!`'s buffer: `_exit` writes nothing out.
    let _ = io::stdout().flush();
    match ran {
        Ok(()) => {
            // An isolated body returns nothing: the record alone says that it returned.
            send(ring, Record::Outcome, &[]);
            exit_now(EXIT_PASSED)
        }
        Err(text) => {
            send(ring, Record::Panicked, cut(&text).as_bytes());
            exit_now(EXIT_PANICKED)
        }
    }
}

/// `text`, cut to [`MAX_TEXT`] bytes at a character boundary.
fn cut(text: &str) -> &str {
    let mut end = text.len().min(MAX_TEXT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Sends one record; a ring that cannot take it leaves the outcome to the exit status.
fn send(ring: &RingFile<Producer>, kind: Record, body: &[u8]) {
    let mut record = Vec::with_capacity(body.len() + 1);
    record.push(kind as u8);
    record.extend_from_slice(body);
    let _ = ring.push(&record);
}
