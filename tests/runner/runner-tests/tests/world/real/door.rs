//! The door of the real libraries, real deadlines, the two watchdogs, and a replay that may depart.

use core::{sync::atomic::Ordering, time::Duration};
use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
    time::Instant,
};

use cleantest::{RealClockScenario, RealClockWorld, prelude::*};
use worldports::{EventfdFlags, Interest, PollEntry, Timestamp, prelude::*};

use super::{Guest, Wait, over_guest};
use crate::{support::caught, world::scheduled::child};

type Handles = Vec<<<RealClockWorld as World>::Threads as Threads>::JoinHandle<()>>;

fn join_all(w: &RealClockWorld, threads: Handles) {
    for mut thread in threads {
        let ended = w.threads().join_by(&mut thread, Timestamp::MAX).expect("joined").expect("ended");
        expect(&ended.is_ok()).eq(true);
    }
}

/// Three callers whose callbacks make world calls, and call the library again, under its lock.
fn crowd(s: RealClockScenario) {
    let w = s.world();
    let guest = Guest::open(&w);
    let threads = (0..3)
        .map(|_| {
            let mine = w.clone();
            let body = move || {
                for _ in 0..5 {
                    guest.step(&mine, || {
                        mine.threads().yield_now();
                        mine.clock().sleep_by(mine.clock().now() + Duration::from_micros(20));
                        // Inside already: the door counts per thread.
                        // SAFETY: the function sleeps, and takes no lock.
                        mine.call::<Wait>(()).run(|| unsafe { (guest.wait)(0) });
                        mine.threads().yield_now();
                    });
                }
            };
            w.threads().spawn("caller", body).expect("a thread")
        })
        .collect();
    join_all(&w, threads);
    // SAFETY: the function takes nothing and reads a flag.
    expect(&unsafe { (guest.crowded)() }).eq(0);
}

#[test]
fn one_thread_at_a_time_is_inside_the_library() {
    Scenario::from_yaml(&over_guest("seeds: 100", "")).on_clock::<RealClock>().each_seed(crowd);
}

/// Sleeps that end in the order of their deadlines, which take as long as they say, while
/// nobody holds the token for longer than `stall_after`.
fn sleepers(s: RealClockScenario) {
    let w = s.world();
    let order = Arc::new(w.threads().mutex(Vec::new()));
    let from = w.clock().now();
    let threads = [30_u64, 10, 20]
        .into_iter()
        .map(|ms| {
            let (mine, order) = (w.clone(), Arc::clone(&order));
            let body = move || {
                let until = from + Duration::from_millis(ms);
                mine.clock().sleep_by(until);
                assert!(mine.clock().now() >= until);
                mine.threads().lock_by(&order, Timestamp::MAX).expect("the lock").push(ms);
            };
            w.threads().spawn("sleeper", body).expect("a thread")
        })
        .collect();
    join_all(&w, threads);
    assert_eq!(*w.threads().lock_by(&order, Timestamp::MAX).expect("the lock"), [10, 20, 30]);
}

#[test]
fn each_thread_wakes_at_its_own_deadline() {
    let yaml = "world: { threads: { seeds: 10, stall_after: 8ms, call_limit: 8ms } }";
    Scenario::from_yaml(yaml).on_clock::<RealClock>().each_seed(sleepers);
}

/// A circle of a join and the door, which some orders form.
fn circle(s: RealClockScenario) {
    let w = s.world();
    let guest = Guest::open(&w);
    let mine = w.clone();
    let mut other = w.threads().spawn("second", move || guest.step(&mine, || {})).expect("a thread");
    guest.step(&w, || {
        w.threads().yield_now();
        assert!(w.threads().join_by(&mut other, Timestamp::MAX).expect("joined").is_some());
    });
}

#[test]
fn a_circle_through_the_door_is_reported_at_once() {
    let from = Instant::now();
    let said = caught(|| Scenario::from_yaml(&over_guest("seeds: 40", "")).on_clock::<RealClock>().each_seed(circle));
    for part in ["deadlock", "The door is part of it", "guest.cg_step", "`second`", "the end of `second`", "may not repeat"] {
        assert!(said.contains(part), "no `{part}` in:\n{said}");
    }
    assert!(from.elapsed() < Duration::from_secs(5), "no bound of real time ended it");
}

/// A call that unwinds leaves the door open behind it.
fn unwinds(s: RealClockScenario) {
    let w = s.world();
    let guest = Guest::open(&w);
    let call = || w.call::<Wait>(()).run(|| -> i32 { panic!("inside the call") });
    assert!(catch_unwind(AssertUnwindSafe(call)).is_err());
    let mine = w.clone();
    let other = w.threads().spawn("second", move || guest.step(&mine, || {})).expect("a thread");
    join_all(&w, vec![other]);
}

#[test]
fn a_call_that_panics_opens_the_door() {
    Scenario::from_yaml(&over_guest("seeds: 5", "")).on_clock::<RealClock>().each_seed(unwinds);
}

const MORE: &str = "CLEANTEST_TEST_ONE_MORE_YIELD";

/// Fails in every run; with `MORE` set it does not make the choices it made without.
fn fails(s: RealClockScenario) {
    let w = s.world();
    let mine = w.clone();
    let other = w
        .threads()
        .spawn("second", move || {
            for _ in 0..4 {
                mine.threads().yield_now();
            }
        })
        .expect("a thread");
    if std::env::var_os(MORE).is_some() {
        join_all(&w, vec![other]);
        panic!("the other way round");
    }
    for _ in 0..4 {
        w.threads().yield_now();
    }
    join_all(&w, vec![other]);
    panic!("as it always ends");
}

#[test]
#[ignore = "a fixture: it fails on purpose, and the test below runs it in a child process"]
fn the_failing_fixture() {
    Scenario::from_yaml("world: { threads: { seed: 5 } }").on_clock::<RealClock>().each_seed(fails);
}

#[test]
fn a_replay_follows_the_record_while_it_fits_and_says_where_it_left_it() {
    const FIXTURE: &str = "world::real::door::the_failing_fixture";
    const LEFT: &str = "this run did not repeat after point";
    let (_, said) = child(FIXTURE, true, &[]);
    let file = said.lines().find_map(|l| l.trim().strip_prefix("schedule: ")).unwrap_or_else(|| panic!("no schedule line:\n{said}"));
    let (status, again) = child(FIXTURE, true, &[("CLEANTEST_REPLAY", file)]);
    assert!(status != Some(0) && again.contains("as it always ends") && !again.contains(LEFT), "{again}");
    let (status, departed) = child(FIXTURE, true, &[("CLEANTEST_REPLAY", file), (MORE, "1")]);
    assert!(status != Some(0) && departed.contains("the other way round"), "{departed}");
    assert_eq!(departed.matches(&format!("cleantest: {LEFT}")).count(), 1, "{departed}");
}

/// A call that waits inside the library for longer than its limit, beside a thread that could run.
fn stuck(s: RealClockScenario) {
    let w = s.world();
    let guest = Guest::open(&w);
    let mine = w.clone();
    let other = w.threads().spawn("ready", move || mine.threads().yield_now()).expect("a thread");
    // SAFETY: the function sleeps.
    w.call::<Wait>(()).run(|| unsafe { (guest.wait)(1_500_000_000) });
    join_all(&w, vec![other]);
}

#[test]
fn a_call_past_its_limit_is_reported_by_name() {
    let said = caught(|| Scenario::from_yaml(&over_guest("seed: 3, call_limit: 100ms", "")).on_clock::<RealClock>().each_seed(stuck));
    for part in ["`guest.cg_wait` on `main` has been inside the library", "the call may wait"] {
        assert!(said.contains(part), "no `{part}` in:\n{said}");
    }
    assert!(!said.contains("made no world call"), "{said}");
}

/// The circle no rule sees: the holder is stopped on the library's lock, which a guest holds
/// while it waits for a lock of the world that a thread which cannot run has.
fn unseen(s: RealClockScenario) {
    let w = s.world();
    let guest = Guest::open(&w);
    let shared = Arc::new(w.threads().mutex(()));
    let held = w.threads().lock_by(&shared, Timestamp::MAX).expect("the lock");
    let (theirs, wanted) = (w.clone(), Arc::clone(&shared));
    guest.later(&w, 0, move || drop(theirs.threads().lock_by(&wanted, Timestamp::MAX).expect("no deadline came")));
    // The library's thread is in its callback by then.
    std::thread::sleep(Duration::from_millis(50));
    guest.step(&w, || {});
    drop(held);
}

#[test]
fn a_circle_through_the_librarys_own_lock_ends_at_the_call_limit_with_its_report() {
    let from = Instant::now();
    let said = caught(|| Scenario::from_yaml(&over_guest("seed: 1, call_limit: 200ms", "")).on_clock::<RealClock>().each_seed(unseen));
    assert!(said.contains("`guest.cg_step` on `main` has been inside the library"), "{said}");
    assert!(from.elapsed() < Duration::from_secs(10));
}

/// A holder that reaches no scheduling point outside any library.
fn computes(s: RealClockScenario) {
    let w = s.world();
    w.threads().yield_now();
    std::thread::sleep(Duration::from_millis(600));
}

#[test]
fn a_holder_outside_the_world_is_the_other_report() {
    let said = caught(|| {
        Scenario::from_yaml(&over_guest("seeds: 1, stall_after: 100ms, call_limit: 20s", ""))
            .on_clock::<RealClock>()
            .each_seed(computes)
    });
    assert!(said.contains("made no world call") && !said.contains("inside the library"), "{said}");
}

/// A descriptor of the machine's turns readable while the only other thread sleeps.
fn polls(s: RealClockScenario) {
    let w = s.world();
    let event = Arc::new(w.os().eventfd(0, EventfdFlags::default()).expect("an eventfd"));
    let (mine, written) = (w.clone(), Arc::clone(&event));
    let other = w
        .threads()
        .spawn("writer", move || {
            mine.clock().sleep_by(mine.clock().now() + Duration::from_millis(2));
            assert!(mine.os().eventfd_write(&*written, 1).expect("written").is_some());
        })
        .expect("a thread");
    let until = w.clock().now() + Duration::from_secs(5);
    let mut entries = [PollEntry::new(&*event, Interest::READABLE)];
    assert!(w.os().poll_by(&mut entries, until).expect("polled").is_some());
    join_all(&w, vec![other]);
}

#[test]
fn a_descriptor_is_waited_for_without_the_token() {
    Scenario::from_yaml("world: { threads: { seeds: 10 } }").on_clock::<RealClock>().each_seed(polls);
}

#[test]
fn keys_of_simulated_time_and_a_real_library_on_it_are_refused() {
    let on_machine = |yaml: &str| caught(|| Scenario::from_yaml(yaml).on_clock::<RealClock>().each_seed(|_| {}));
    for (yaml, key) in [
        ("world: { clock: { at: 0 } }", "world.clock"),
        ("world: { threads: { still_after: 1s } }", "world.threads.still_after"),
        ("world: { threads: { max_unyielding: 10 } }", "world.threads.max_unyielding"),
    ] {
        let said = on_machine(yaml);
        assert!(said.contains(key) && said.contains("simulated time"), "{yaml}: {said}");
    }
    let said = caught(|| Scenario::from_yaml(&over_guest("seeds: 1", "")).each_seed(|_| {}));
    assert!(said.contains("is real") && said.contains(".on_clock::<RealClock>()"), "{said}");
    let said = caught(|| Scenario::from_yaml("world: { threads: { call_limit: 1s } }").each_seed(|_| {}));
    assert!(said.contains("call_limit") && said.contains(".on_clock::<RealClock>()"), "{said}");
}

#[test]
fn every_other_world_still_moves_its_own_time() {
    // Beside a run on the machine's clock in this process, a world on simulated time keeps its own.
    let run = std::thread::spawn(|| Scenario::from_yaml("world: { threads: { seeds: 5 } }").on_clock::<RealClock>().each_seed(sleepers));
    for _ in 0..200 {
        let w = SimWorld::new();
        let word = <<SimWorld as World>::Threads as Threads>::Atomic::<u32>::new(0);
        word.store(1, Ordering::Release);
        w.clock().advance(Duration::from_secs(60));
        assert_eq!(w.clock().now(), Timestamp::from_nanos(60_000_000_000));
    }
    run.join().expect("the run passes");
}
