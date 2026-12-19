//! A hook of the test that panics before a library's call that must be made.

use core::{ffi::c_int, num::NonZeroI32, time::Duration};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use worldports::{ByCode, Call, Clock as _, Code, LibraryCall, Threads as _, Timestamp, World as _, WorldExt as _};

use crate::{RealClockWorld, provider::HOOK_PANICS};

const AGAIN: NonZeroI32 = NonZeroI32::new(libc::EAGAIN).expect("not zero");

struct Release;

impl Call for Release {
    const ENTRY: &'static str = "unlisted.release";
}

impl LibraryCall for Release {
    type Handle = ();
    type Returned = c_int;
    type Fails = ByCode;
    const CODES: &'static [Code] = &[("EAGAIN", AGAIN)];
    const MAY_WAIT: bool = false;
    const MOVES_OWNERSHIP: bool = false;
}

/// The call is made all the same, alone inside the door; the panic comes out once it has ended,
/// and the door is open behind it.
#[test]
#[cfg_attr(miri, ignore = "runs on the machine's clock")]
fn a_hook_that_panics_before_a_call_that_must_run_leaves_the_door_open() {
    RealClockWorld::each_seed(10, |w| {
        let inside = Arc::new(AtomicBool::new(false));
        let (theirs, alone) = (w.clone(), Arc::clone(&inside));
        let mut other = w
            .threads()
            .spawn("second", move || {
                theirs.call::<Release>(()).run(|| {
                    assert!(!alone.load(Ordering::Relaxed), "two threads inside");
                    0
                });
            })
            .expect("a thread");
        let mut made = false;
        HOOK_PANICS.set(true);
        let call = AssertUnwindSafe(|| {
            w.call::<Release>(()).run_always(|| {
                inside.store(true, Ordering::Relaxed);
                w.clock().sleep_by(w.clock().now() + Duration::from_micros(50));
                inside.store(false, Ordering::Relaxed);
                made = true;
                0
            })
        });
        assert!(catch_unwind(call).is_err(), "the panic was lost");
        assert!(made, "the call was not made");
        let ended = w.threads().join_by(&mut other, Timestamp::MAX).expect("joined").expect("ended");
        assert!(ended.is_ok(), "the door stayed shut, or two threads were inside");
    });
}

/// Two tests that sweep on the machine's clock do not share a name, under which the evidence of
/// one would replace the other's.
#[test]
#[cfg_attr(miri, ignore = "runs on the machine's clock")]
fn a_sweep_on_the_machines_clock_is_named_by_its_test() {
    RealClockWorld::each_seed(1, |w| {
        let name = w.test_id().name();
        assert!(name.ends_with("a_sweep_on_the_machines_clock_is_named_by_its_test") || name.contains("hook_panic.rs:"), "{name}");
    });
}
