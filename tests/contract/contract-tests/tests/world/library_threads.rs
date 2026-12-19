//! The threads a simulated library runs of its own: a host function the toy card launches, run on
//! the library's thread `toy-callbacks`, and what a thread does about wakes, a stop, a panic, a
//! fork and the world's end.

use std::{
    ffi::{c_int, c_void},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    thread,
    time::Duration,
};

use cleantest_contract::{
    SimWorld, isolated_test,
    scheduled::{RunEnded, RunSettings, Stopped, Sweep},
};
use cleantest_sim::provider::LibraryThread;
use toycard::{TOY, Toy, symbol};
use worldports::{Timestamp, prelude::*};

use super::cards::{cards, scheduled};
use crate::support::{expect, world_from};

const FILE: &str = "libtoycard.so.1";
/// When the card gets to the host functions these tests launch.
const DUE: Duration = Duration::from_micros(40);

type Launch = unsafe extern "C" fn(u64, u64, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void) -> c_int;

/// A host function: what it is to do in the world, and what it did.
struct Called {
    world: SimWorld,
    run: fn(&SimWorld),
    /// The thread it ran on.
    on: Mutex<Option<String>>,
    at: AtomicU64,
    /// 1 once it began, 2 once it has returned.
    state: AtomicU32,
}

impl Called {
    fn new(world: &SimWorld, run: fn(&SimWorld)) -> Arc<Self> {
        Arc::new(Self {
            world: world.clone(),
            run,
            on: Mutex::new(None),
            at: AtomicU64::new(0),
            state: AtomicU32::new(0),
        })
    }
    fn state(&self) -> u32 {
        self.state.load(Ordering::Acquire)
    }
    fn on(&self) -> Option<String> {
        self.on.lock().expect("not poisoned").clone()
    }
}

/// # Safety
///
/// `argument` is an `Arc<Called>`'s, whose count is the callback's.
unsafe extern "C" fn called(argument: *mut c_void) {
    // SAFETY: by the function's contract.
    let c = unsafe { Arc::from_raw(argument.cast::<Called>().cast_const()) };
    c.state.store(1, Ordering::Release);
    *c.on.lock().expect("not poisoned") = thread::current().name().map(Into::into);
    c.at.store(c.world.clock().now().as_nanos(), Ordering::Release);
    (c.run)(&c.world);
    c.state.store(2, Ordering::Release);
}

/// Has `toy0` launch `run` after [`DUE`].
fn launch(w: &SimWorld, run: fn(&SimWorld)) -> Arc<Called> {
    let dev = Toy::load(w).open(c"toy0").expect("toy0");
    // SAFETY: `Launch` is its signature.
    let toy_launch: Launch = unsafe { symbol(w, TOY, c"toy_launch") };
    let c = Called::new(w, run);
    let argument = Arc::into_raw(Arc::clone(&c)).cast_mut().cast();
    // SAFETY: `called` takes the count `argument` is, on whatever thread it runs.
    let r = unsafe { toy_launch(dev, 40_000, Some(called), argument) };
    assert_eq!(r, 0, "toy_launch");
    c
}

#[test]
#[cfg_attr(miri, ignore = "real time")]
fn a_host_function_runs_on_the_library_s_thread_when_the_test_moves_time() {
    let w = cards("", "host-function-free");
    let start = w.clock().now();
    let c = launch(&w, |_| {});
    expect(&c.state()).eq(0);
    w.clock().advance(DUE * 2);
    // The advance waited for the library's thread to sleep again.
    expect(&c.state()).eq(2);
    expect(&c.on()).eq(Some("toy-callbacks".to_owned()));
    expect(&c.at.load(Ordering::Acquire)).eq((start + DUE).as_nanos());
}

#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_host_function_runs_on_the_library_s_thread_in_every_scheduled_run() {
    SimWorld::sweep(
        &Sweep::seeds(100),
        || cards("", "host-function-seeds"),
        |w| {
            let start = w.clock().now();
            let c = launch(&w, |_| {});
            w.clock().sleep_by(start + DUE * 2);
            while c.state() < 2 {
                w.threads().yield_now();
            }
            assert_eq!(c.on().as_deref(), Some("toy-callbacks"));
            assert!(c.at.load(Ordering::Acquire) >= (start + DUE).as_nanos());
        },
    );
}

/// What a host function calls is the program's own: a fault armed on it fires.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn what_a_host_function_calls_is_told_as_the_program_s() {
    let w = cards("toy.open: { nth: 2, fail: EINVAL }", "host-function-told");
    let c = launch(&w, |w| assert_eq!(Toy::load(w).open(c"toy1"), Err(-libc::EINVAL)));
    w.clock().advance(DUE);
    expect(&c.state()).eq(2);
}

/// The steps end while the host function runs: the run's end waits for it on every seed, and
/// the library's thread, asleep again, holds nothing up.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_host_function_in_flight_is_waited_for_at_the_end_of_every_run() {
    for seed in 1..=100 {
        let (c, ran) = scheduled(&cards("", "host-function-in-flight"), seed, |w| {
            let c = launch(w, |w| w.clock().sleep_by(w.clock().now() + Duration::from_millis(1)));
            while c.state() == 0 {
                w.clock().sleep_by(w.clock().now() + Duration::from_micros(1));
            }
            c
        });
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
        assert_eq!(c.expect("the steps ended").state(), 2, "seed {seed}");
    }
}

#[test]
#[cfg_attr(miri, ignore = "real time")]
fn a_host_function_in_flight_is_waited_for_when_a_free_world_ends() {
    let w = cards("", "host-function-in-flight-free");
    // In real time: the world's own stands still.
    let c = launch(&w, |_| thread::sleep(Duration::from_millis(50)));
    w.clock().begin_advance();
    while w.clock().fire_next(w.clock().now() + DUE) && c.state() == 0 {}
    drop(w);
    expect(&c.state()).eq(2);
}

#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_host_function_that_waits_for_ever_is_named_with_the_entry_it_was_given_to() {
    let (_, ran) = scheduled(&cards("", "host-function-stuck"), 3, |w| {
        launch(w, |w| assert!(w.threads().park_by(Timestamp::MAX).is_none()));
        w.clock().sleep_by(w.clock().now() + DUE * 2);
    });
    let RunEnded::Stopped { kind, threads, .. } = ran.end else { panic!("{:?}", ran.end) };
    expect(&kind).eq(Stopped::Deadlock);
    let of_library: Vec<_> = threads.iter().filter(|(name, _)| name == "toy-callbacks").map(|(_, call)| call.as_str()).collect();
    expect(&of_library).eq(vec!["threads.park_by, in a callback of toy.launch"]);
}

/// The run's own thread stops inside a C function, whose frames cannot unwind: the run is
/// reported, and the test binary lives.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_run_stopped_inside_a_c_function_is_reported() {
    let mut settings = RunSettings::seeded(3);
    settings.rule.horizon = Duration::from_micros(50);
    let ran = cards("", "stopped-in-c").run_scheduled(&settings, |w| {
        let toy = Toy::load(&w);
        let dev = toy.open(c"toy0").expect("toy0");
        toy.queue(dev, 1);
        assert_eq!(toy.wait(dev, 1, Duration::from_secs(1)), None);
    });
    let RunEnded::Stopped { kind, .. } = ran.end else { panic!("{:?}", ran.end) };
    expect(&kind).eq(Stopped::Horizon);
}

#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_host_function_not_yet_due_at_the_end_is_dropped_and_counted() {
    let w = cards("", "host-function-not-due");
    let kept = w.clone();
    let (c, ran) = scheduled(&w, 5, |w| launch(w, |_| {}));
    expect(&ran.end).eq(RunEnded::Finished);
    drop(w);
    expect(&c.expect("the steps ended").state()).eq(0);
    let lines = kept.journal().lines();
    assert!(lines.iter().any(|l| l.contains("1 piece(s) of work were not due")), "{lines:#?}");
}

/// Counts its steps on a thread of libtoycard's.
fn counting(w: &SimWorld) -> (LibraryThread, Arc<AtomicU32>) {
    let steps = Arc::new(AtomicU32::new(0));
    let count = Arc::clone(&steps);
    let e = w.provider(FILE).expect("simulated");
    let thread = e.spawn("toy-counter", move |_| {
        count.fetch_add(1, Ordering::AcqRel);
    });
    (thread, steps)
}

#[test]
fn each_wake_is_a_step_until_the_thread_is_stopped() {
    let w = cards("", "library-thread-wakes");
    let (thread, steps) = counting(&w);
    for n in 1..=3 {
        thread.wake();
        w.clock().quiesce();
        expect(&steps.load(Ordering::Acquire)).eq(n);
    }
    thread.stop();
    thread.clone().wake();
    thread.stop();
    w.clock().quiesce();
    expect(&steps.load(Ordering::Acquire)).eq(3);
    let (kept, steps) = counting(&w);
    drop(w);
    kept.wake();
    expect(&steps.load(Ordering::Acquire)).eq(0);
}

/// Wakes before the step starts are one step, and one made while it runs is kept: on every seed
/// at least one step follows the last wake.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn no_wake_is_lost() {
    for seed in 1..=200 {
        let (seen, ran) = scheduled(&cards("", "library-thread-kept"), seed, |w| {
            let (wanted, seen) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
            let (theirs, saw) = (Arc::clone(&wanted), Arc::clone(&seen));
            let thread = w.provider(FILE).expect("simulated").spawn("toy-reader", move |e| {
                let now = theirs.load(Ordering::Acquire);
                e.clock().sleep_by(e.clock().now() + Duration::from_nanos(50));
                saw.store(now, Ordering::Release);
            });
            for n in 1..=4 {
                wanted.store(n, Ordering::Release);
                thread.wake();
                w.threads().yield_now();
            }
            while seen.load(Ordering::Acquire) < 4 {
                w.clock().sleep_by(w.clock().now() + Duration::from_nanos(50));
            }
            seen.load(Ordering::Acquire)
        });
        assert_eq!((seen, ran.end), (Some(4), RunEnded::Finished), "seed {seed}");
    }
}

#[test]
fn a_step_that_panics_fails_the_test_by_name_and_is_the_thread_s_last() {
    let steps = Arc::new(AtomicU32::new(0));
    let count = Arc::clone(&steps);
    let failed = catch_unwind(AssertUnwindSafe(|| {
        let w = cards("", "library-thread-panics");
        let thread = w.provider(FILE).expect("simulated").spawn("toy-broken", move |_| {
            count.fetch_add(1, Ordering::AcqRel);
            panic!("no card");
        });
        for _ in 0..2 {
            thread.wake();
            w.clock().quiesce();
        }
    }));
    let text = failed.expect_err("the test fails").downcast::<String>().map_or_else(|_| String::new(), |t| *t);
    assert!(text.contains("libtoycard.so.1: its thread `toy-broken` panicked in a step: no card"), "{text}");
    expect(&steps.load(Ordering::Acquire)).eq(1);
}

#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn a_fork_s_child_starts_threads_of_its_own() {
    // A world with cards starts no child.
    let w = world_from("libraries: { libtoycard.so.1: {} }", "library-thread-fork").expect("a world");
    let child = w.fork_with(|cw| {
        let (own, steps) = counting(&cw);
        own.wake();
        cw.clock().quiesce();
        i32::try_from(steps.load(Ordering::Acquire)).unwrap_or(-1)
    });
    expect(&child.value().as_i64()).eq(Some(1));
}

#[test]
fn a_callback_is_refused_with_the_library_s_state_held() {
    let w = cards("", "library-thread-held");
    let e = w.provider(FILE).expect("simulated");
    let held = catch_unwind(AssertUnwindSafe(|| e.state(|n: &mut u32| e.call_program::<toycard::calls::Launch, _>(|| *n))));
    let text = held.expect_err("refused").downcast::<String>().map_or_else(|_| String::new(), |t| *t);
    assert!(text.contains("`e.call_program` inside a closure given to `e.state`"), "{text}");
    // SAFETY: `Launch` is its signature.
    let launched: Launch = unsafe { symbol(&w, TOY, c"toy_launch") };
    let dev = Toy::load(&w).open(c"toy0").expect("toy0");
    // SAFETY: no function is given, which the library refuses.
    expect(&unsafe { launched(dev, 0, None, ptr::null_mut()) }).eq(-libc::EINVAL);
}
