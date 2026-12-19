//! A forked child's endings: a refusal of the parent's world ends the child without
//! unwinding, and the runtime boundary's fork handlers run in it. Each runs isolated, the
//! one way a fork is allowed under parallel `cargo test`.

use std::sync::atomic::{AtomicBool, Ordering};

use cleantest_contract::{ChildOutcome, SimWorld, isolated_test};
use worldports::{Fs as _, World as _};

use crate::support::expect;

/// The parent's world used in a forked child, again from a drop while the first refusal would
/// unwind: the refusal ends the child down its ring without unwinding, so it ends `panicked:`
/// naming the door, never aborted by a second panic during the unwind.
#[isolated_test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_refusal_in_a_forked_child_ends_it_without_unwinding() {
    struct Again<'w>(&'w SimWorld);
    impl Drop for Again<'_> {
        fn drop(&mut self) {
            let _ = self.0.fs().read_to_string("/spx");
        }
    }
    let w = SimWorld::new();
    let c = w.fork_with(|_cw| {
        let _again = Again(&w);
        i32::from(w.fs().write("/spx", "4800").is_err())
    });
    match c.wait() {
        ChildOutcome::Panicked(m) => expect(&m.as_str()).contains_substring("`w.fs()` on the parent's world, in a child `fork_with` forked"),
        other => panic!("not ended by the refusal: {other:?}"),
    }
}

/// Set by the child handler below, in the process the handler runs in.
static IN_CHILD_HANDLER: AtomicBool = AtomicBool::new(false);

extern "C" fn mark_child() {
    IN_CHILD_HANDLER.store(true, Ordering::Relaxed);
}

/// The runtime boundary's fork handlers: a library's `pthread_atfork` child handler runs
/// in a `fork_with` child before `f`, and not in the parent.
#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_pthread_atfork_child_handler_runs_in_a_forked_child() {
    // SAFETY: `mark_child` is an `extern "C" fn` that stores one atomic, which is
    // async-signal-safe as a fork's child handler must be; no prepare or parent handler.
    let r = unsafe { libc::pthread_atfork(None, None, Some(mark_child)) };
    assert_eq!(r, 0, "pthread_atfork");
    let w = SimWorld::new();
    let c = w.fork_with(|_cw| i32::from(IN_CHILD_HANDLER.load(Ordering::Relaxed)));
    expect(&c.value().as_i64()).eq(Some(1));
    expect(&IN_CHILD_HANDLER.load(Ordering::Relaxed)).eq(false);
}
