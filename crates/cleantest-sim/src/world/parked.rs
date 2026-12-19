//! A scenario's end parked on its thread (`RunnerWorld::park_end`): the scenario dropped at
//! the end of the statement that built its world (`Scenario::from_yaml(..).world()`), and its
//! end runs on this thread once the world's other handles are gone:
//!
//! - at the drop of the last other handle, when that drop is on this thread;
//! - at the run's epilogue (`settle`: the isolated worker and `#[sim_test]` call it before the
//!   test's outcome is decided), which fails the test, naming the cause, if a clone is still
//!   held;
//! - at the thread's end, for a plain `#[test]`. A world nothing else holds ends there; a
//!   failing end, or a clone still alive, aborts the process after writing why (libtest has
//!   already reported the test, so nothing else can fail it).
//!
//! An entry is the parking process's own: a forked child forgets the entries it inherited and
//! never runs them.

use core::{cell::RefCell, mem, panic::AssertUnwindSafe};
use std::{
    boxed::Box,
    eprintln, format, panic, process,
    string::String,
    sync::{Arc, Weak},
    thread, thread_local,
    vec::Vec,
};

use super::Inner;

/// One parked end, keyed by its world.
struct Parked {
    /// The world: the parked end owns its owner handle, so it lives while the entry exists, and
    /// its strong count says how many other handles are left.
    world: Weak<Inner>,
    /// The process that parked it.
    pid: u32,
    /// The test the world is named for, for a report.
    test: String,
    end: Box<dyn FnOnce()>,
}

/// The ends parked on one thread.
struct ParkedEnds(RefCell<Vec<Parked>>);

/// Why the end of the world of `test` could not wait for its last handle.
fn held_cause(test: &str, others: usize) -> String {
    format!(
        "{test}: a scenario dropped before its world (`Scenario::from_yaml(..).world()` in one statement) ended with {others} other handle(s) of its world still held (a clone kept by a thread that outlives the test, or leaked); hold the scenario in a `let` (`let s = Scenario::from_yaml(..); let w = s.world();`), whose end closes the world while clones remain, or drop every clone before the test ends"
    )
}

impl Drop for ParkedEnds {
    #[expect(clippy::print_stderr, reason = "the process aborts next, and stderr is the only place left to say why")]
    fn drop(&mut self) {
        let entries = mem::take(self.0.get_mut());
        let pid = process::id();
        for p in entries {
            if p.pid != pid {
                // Inherited by a forked child: the parent's, never run or dropped here.
                mem::forget(p);
                continue;
            }
            let others = p.world.strong_count().saturating_sub(1);
            if others > 0 {
                eprintln!("cleantest: {}", held_cause(&p.test, others));
                process::abort();
            }
            // Only the parked owner is left: the end runs here, on its own thread.
            let test = p.test;
            if panic::catch_unwind(AssertUnwindSafe(p.end)).is_err() {
                eprintln!(
                    "cleantest: {test}: the end of a scenario dropped before its world (`Scenario::from_yaml(..).world()` in one statement) failed at the end of the test's thread, after libtest reported the test (the failure is printed above); the process aborts so the failure is not lost: hold the scenario in a `let`, or drop the world on the test's thread"
                );
                process::abort();
            }
        }
    }
}

thread_local! {
    static PARKED: ParkedEnds = const { ParkedEnds(RefCell::new(Vec::new())) };
}

/// Parks `end` on this thread for `world`, named for `test`.
pub(super) fn park(world: &Arc<Inner>, test: String, end: Box<dyn FnOnce()>) {
    let entry = Parked {
        world: Arc::downgrade(world),
        pid: process::id(),
        test,
        end,
    };
    PARKED.with(|p| p.0.borrow_mut().push(entry));
}

/// Takes the end this process parked on this thread for `world`, if any. `None` too while the
/// thread's parked ends are being destroyed.
pub(super) fn take(world: &Arc<Inner>) -> Option<Box<dyn FnOnce()>> {
    let pid = process::id();
    PARKED
        .try_with(|p| {
            let mut v = p.0.borrow_mut();
            v.iter().position(|e| e.pid == pid && core::ptr::eq(e.world.as_ptr(), Arc::as_ptr(world))).map(|i| v.swap_remove(i).end)
        })
        .ok()
        .flatten()
}

/// The run's epilogue on this thread: runs every end this process parked here. A world still
/// held by another handle ends too (its clones see a closed world, as a held scenario's do),
/// and then the test fails naming the cause, unless it is already failing.
///
/// # Panics
///
/// When a parked end fails, or a parked world was still held.
pub(super) fn settle() {
    let pid = process::id();
    let Ok(entries) = PARKED.try_with(|p| mem::take(&mut *p.0.borrow_mut())) else { return };
    let mut held = Vec::new();
    for p in entries {
        if p.pid != pid {
            mem::forget(p);
            continue;
        }
        let others = p.world.strong_count().saturating_sub(1);
        if others > 0 {
            held.push(held_cause(&p.test, others));
        }
        (p.end)();
    }
    if !held.is_empty() && !thread::panicking() {
        panic!("{}", held.join("\n"));
    }
}
