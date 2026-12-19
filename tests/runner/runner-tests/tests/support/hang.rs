//! Running a wait that may never end: the test watches it from outside for a bounded time.
//! cleantest never judges whether a wait can end, so a wait nothing ends is seen
//! here as `Hung`; in a real test, nextest's timeout ends it.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::mpsc,
    thread,
    time::Duration,
};

use super::payload_text;

/// What a watched run did.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// It returned this text.
    Returned(String),
    /// It panicked with this message.
    Panicked(String),
    /// It was still waiting when the watch ended (its thread is left parked).
    Hung,
}

/// Runs `f` on a thread of its own and watches it for `ms` milliseconds of wall time.
#[cfg(not(miri))]
pub fn watch(ms: u64, f: impl FnOnce() -> String + Send + 'static) -> Outcome {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        // The watch may have ended (`Hung`), dropping the receiver: nothing is left to tell.
        let _ = tx.send(catch_unwind(AssertUnwindSafe(f)));
    });
    match rx.recv_timeout(Duration::from_millis(ms)) {
        Ok(Ok(s)) => Outcome::Returned(s),
        Ok(Err(p)) => Outcome::Panicked(payload_text(&*p)),
        Err(_) => Outcome::Hung,
    }
}

/// Runs `f` on a thread of its own and joins it: under Miri a run that ends runs to its end,
/// and the runs that hang by design are ignored (Miri refuses a thread left behind at exit).
///
/// # Panics
///
/// When the thread cannot be joined, which `catch_unwind` inside it rules out.
#[cfg(miri)]
pub fn watch(_ms: u64, f: impl FnOnce() -> String + Send + 'static) -> Outcome {
    match thread::spawn(move || catch_unwind(AssertUnwindSafe(f))).join().expect("invariant: the thread catches its own panic") {
        Ok(s) => Outcome::Returned(s),
        Err(p) => Outcome::Panicked(payload_text(&*p)),
    }
}
