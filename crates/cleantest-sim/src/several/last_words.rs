//! What a program of a sweep's run said as it panicked, kept for the sweep's report, which would
//! otherwise print it a second time.
//!
//! ```text
//!   panic! in a program ─▶ the hook keeps "panicked at <place>:\n<message>" ─▶ the sweep prints it
//!   panic! elsewhere    ─▶ the hook there was before prints it, as ever
//! ```

use core::{any::Any, cell::RefCell};
use std::{
    backtrace::{Backtrace, BacktraceStatus},
    borrow::ToOwned as _,
    boxed::Box,
    format,
    io::{self, Write as _},
    panic::{self, PanicHookInfo},
    string::String,
    sync::Once,
};

use cleantest_process::panic_text;

use crate::sched::run;

/// What the panics of a program's main thread said.
enum Words {
    /// The thread is no such thread: its panics are printed at once.
    Printed,
    Kept(String),
}

std::thread_local! {
    static WORDS: RefCell<Words> = const { RefCell::new(Words::Printed) };
}

/// Keeps what the calling thread's panics say from here on, if a sweep runs it.
pub(super) fn listen() {
    static HOOK: Once = Once::new();
    if run::swept().is_none() {
        return;
    }
    HOOK.call_once(|| {
        let before = panic::take_hook();
        panic::set_hook(Box::new(move |info| {
            if !keep(info) {
                before(info);
            }
        }));
    });
    WORDS.set(Words::Kept(String::new()));
}

/// Whether what the calling thread panics with is kept for the sweep.
pub(crate) fn listens() -> bool {
    // A thread whose locals are gone is past its program.
    WORDS.try_with(|w| matches!(*w.borrow(), Words::Kept(_))).unwrap_or(false)
}

fn keep(info: &PanicHookInfo<'_>) -> bool {
    if !listens() {
        return false;
    }
    let place = info.location().map_or_else(String::new, |at| format!(" at {at}"));
    let mut said = format!("panicked{place}:\n{}", panic_text(info.payload()));
    let trace = Backtrace::capture();
    if trace.status() == BacktraceStatus::Captured {
        said.push_str(&format!("\nstack backtrace:\n{trace}"));
    }
    WORDS.set(Words::Kept(said));
    true
}

/// Returns how the calling thread's program failed, which panicked with `payload`.
pub(super) fn of(payload: &(dyn Any + Send)) -> String {
    let text = panic_text(payload);
    // A failed check says where it stands, and no hook has seen it.
    if text.starts_with("failed at ") {
        return text.to_owned();
    }
    match WORDS.replace(Words::Printed) {
        Words::Kept(said) if !said.is_empty() => said,
        _ => format!("panicked: {text}"),
    }
}

/// Prints what a panic said that the program caught itself: no report will.
pub(super) fn print_unused() {
    if let Words::Kept(said) = WORDS.replace(Words::Printed)
        && !said.is_empty()
    {
        // A test whose stderr is gone has nobody to tell.
        drop(writeln!(io::stderr(), "a program caught a panic: it {said}"));
    }
}
