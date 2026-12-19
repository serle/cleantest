//! A seed sweep's own bounds and variables: `CLEANTEST_SEED` runs one seed, the determinism
//! double-run runs each seed twice and fails where the two differ, and the sweep's real-time
//! bounds are keys of `world.threads:`.

use core::{
    future::poll_fn,
    sync::atomic::{AtomicU32, Ordering},
    task::{Poll, Waker},
    time::Duration,
};
use std::{
    env, process,
    sync::{Arc, Mutex as StdMutex},
};

use cleantest::{Sim, prelude::*};
use cleantest_contract::{SimWorld, scheduled::Sweep};
use worldports::{Timestamp, prelude::*};

use crate::support::caught;

/// Two threads that each yield once, and the run's own thread that joins them.
fn two_yielders(s: Scenario) {
    let w = s.world();
    let t = w.threads();
    let mut both = Vec::new();
    for name in ["bid", "ask"] {
        let theirs = w.clone();
        both.push(t.spawn(name, move || theirs.threads().yield_now()).expect("a thread"));
    }
    let mut joined = 0_u32;
    for mut one in both {
        t.join_by(&mut one, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
        joined += 1;
    }
    s.check("joined", &joined);
}

/// How many runs the nondeterministic steps have made in this process.
static RUNS: AtomicU32 = AtomicU32::new(0);

/// Steps that decide outside the world: every other run, a thread yields once more.
fn decides_outside(s: Scenario) {
    let w = s.world();
    let t = w.threads();
    let extra = RUNS.fetch_add(1, Ordering::Relaxed) % 2 == 1;
    let theirs = w.clone();
    let mut one = t
        .spawn("quoter", move || {
            theirs.threads().yield_now();
            if extra {
                theirs.threads().yield_now();
            }
        })
        .expect("a thread");
    t.yield_now();
    t.join_by(&mut one, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
    s.check("joined", &1_u32);
}

#[test]
#[ignore = "a fixture: run by the variable tests below, in a child process with a variable set"]
fn a_sweep_of_alike_runs_fixture() {
    Scenario::from_yaml("world: { threads: { seeds: 8 } }\nchecks: { joined: 2 }").each_seed(two_yielders);
}

#[test]
#[ignore = "a fixture: run by the determinism test below, in a child process with the variable set"]
fn a_sweep_that_decides_outside_the_world_fixture() {
    Scenario::from_yaml("world: { threads: { seeds: 4 } }\nchecks: { joined: 1 }").each_seed(decides_outside);
}

/// Says that a run was made, which its thread ends alike each time.
fn alike(w: SimWorld) {
    println!("a run");
    let theirs = w.clone();
    let mut one = w.threads().spawn("quoter", move || theirs.threads().yield_now()).expect("a thread");
    w.threads().join_by(&mut one, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
}

#[test]
#[ignore = "a fixture: run by the variable tests below, in a child process with a variable set"]
fn each_seed_of_a_world_fixture() {
    SimWorld::each_seed(8, alike);
}

#[test]
#[ignore = "a fixture: run by the variable tests below, in a child process with a variable set"]
fn a_sweep_of_a_world_fixture() {
    SimWorld::sweep(&Sweep::seeds(8), SimWorld::new, alike);
}

#[test]
#[ignore = "a fixture: run by the variable tests below, in a child process with a variable set"]
fn a_world_outside_a_sweep_fixture() {
    drop(SimWorld::new());
}

#[test]
#[ignore = "a fixture: run by the variable tests below, in a child process with a variable set"]
fn a_scenario_outside_a_sweep_fixture() {
    Scenario::from_yaml("world: { clock: { at: 0 } }\nchecks: { n: 1 }").check("n", &1);
}

#[test]
#[ignore = "a fixture: run by the cap's test below, in a child process with the variable set"]
fn a_sweep_of_one_named_seed_fixture() {
    let mut sweep = Sweep::seeds(8);
    sweep.seed = Some(42);
    SimWorld::sweep(&sweep, SimWorld::new, |_| println!("seed {:#x}", 42));
}

/// Runs the fixture `test` of this binary in a child process with `vars` set: its exit status
/// and what it wrote.
fn child(test: &str, vars: &[(&str, &str)]) -> (Option<i32>, String) {
    let mut command = process::Command::new(env::current_exe().expect("this binary"));
    command.args(["--exact", test, "--ignored", "--nocapture", "--test-threads", "1"]);
    for name in ["CLEANTEST_SEED", "CLEANTEST_SEEDS", "CLEANTEST_REPLAY", "CLEANTEST_CHECK_DETERMINISM"] {
        command.env_remove(name);
    }
    command.envs(vars.iter().copied());
    let out = command.output().expect("the child ran");
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    (out.status.code(), said)
}

#[test]
fn the_seed_variable_and_the_determinism_double_run_are_taken_by_a_sweep() {
    const FIXTURE: &str = "world::seed_sweeps::a_sweep_of_alike_runs_fixture";
    for vars in [
        &[("CLEANTEST_SEED", "0x5eed0042")][..],
        &[("CLEANTEST_CHECK_DETERMINISM", "1")],
        &[("CLEANTEST_SEED", "7"), ("CLEANTEST_CHECK_DETERMINISM", "1")],
    ] {
        let (status, said) = child(FIXTURE, vars);
        assert_eq!(status, Some(0), "{vars:?}: the sweep takes the variables, and passes:\n{said}");
        assert!(said.contains("1 passed"), "{vars:?}: the fixture ran:\n{said}");
    }
}

#[test]
fn a_sweep_of_worlds_takes_the_variables_a_scenario_s_does() {
    for fixture in ["each_seed_of_a_world_fixture", "a_sweep_of_a_world_fixture"] {
        let fixture = format!("world::seed_sweeps::{fixture}");
        for (vars, runs) in [
            (&[][..], 8),
            (&[("CLEANTEST_SEED", "0x5eed0042")], 1),
            (&[("CLEANTEST_CHECK_DETERMINISM", "1")], 16),
            (&[("CLEANTEST_SEED", "7"), ("CLEANTEST_CHECK_DETERMINISM", "1")], 2),
        ] {
            let (status, said) = child(&fixture, vars);
            assert_eq!(status, Some(0), "{fixture} under {vars:?}:\n{said}");
            assert_eq!(said.matches("a run\n").count(), runs, "{fixture} under {vars:?}:\n{said}");
        }
    }
}

/// The variables may be set for a whole suite, most of whose worlds no sweep makes.
#[test]
fn a_world_no_sweep_makes_passes_over_the_sweep_s_variables() {
    for fixture in ["a_world_outside_a_sweep_fixture", "a_scenario_outside_a_sweep_fixture"] {
        for var in ["CLEANTEST_SEED", "CLEANTEST_CHECK_DETERMINISM", "CLEANTEST_SEEDS"] {
            let (status, said) = child(&format!("world::seed_sweeps::{fixture}"), &[(var, "1")]);
            assert_eq!(status, Some(0), "{fixture} under {var}:\n{said}");
        }
    }
}

#[test]
fn the_cap_lowers_a_sweep_s_count_and_never_raises_it() {
    const EACH_SEED: &str = "world::seed_sweeps::each_seed_of_a_world_fixture";
    for (vars, runs, capped) in [
        (&[("CLEANTEST_SEEDS", "3")][..], 3, true),
        (&[("CLEANTEST_SEEDS", "8")], 8, false),
        (&[("CLEANTEST_SEEDS", "100")], 8, false),
        (&[("CLEANTEST_SEEDS", "3"), ("CLEANTEST_SEED", "7")], 1, false),
        (&[("CLEANTEST_SEEDS", "3"), ("CLEANTEST_CHECK_DETERMINISM", "1")], 6, true),
    ] {
        let (status, said) = child(EACH_SEED, vars);
        assert_eq!(status, Some(0), "{vars:?}:\n{said}");
        assert_eq!(said.matches("a run\n").count(), runs, "{vars:?}:\n{said}");
        let line = format!("cleantest: {EACH_SEED}: CLEANTEST_SEEDS=3 caps its 8 seeds at 3");
        assert_eq!(said.contains(&line), capped, "{vars:?}:\n{said}");
    }
}

/// A test that names its seed means that one: the cap leaves it.
#[test]
fn the_cap_leaves_a_sweep_that_names_its_seed() {
    let (status, said) = child("world::seed_sweeps::a_sweep_of_one_named_seed_fixture", &[("CLEANTEST_SEEDS", "1")]);
    assert_eq!(status, Some(0), "{said}");
    assert!(said.contains("seed 0x2a") && !said.contains("CLEANTEST_SEEDS"), "{said}");
}

#[test]
fn a_cap_that_is_no_count_is_refused() {
    for cap in ["0", "few", "-1", ""] {
        let (status, said) = child("world::seed_sweeps::each_seed_of_a_world_fixture", &[("CLEANTEST_SEEDS", cap)]);
        assert_ne!(status, Some(0), "{cap:?}:\n{said}");
        assert!(said.contains(&format!("CLEANTEST_SEEDS={cap}: not a count of seeds")), "{cap:?}:\n{said}");
    }
}

#[test]
fn a_seed_whose_two_runs_differ_fails_the_determinism_double_run() {
    const FIXTURE: &str = "world::seed_sweeps::a_sweep_that_decides_outside_the_world_fixture";
    let (status, said) = child(FIXTURE, &[]);
    assert_eq!(status, Some(0), "once each, every seed passes:\n{said}");
    let (status, said) = child(FIXTURE, &[("CLEANTEST_CHECK_DETERMINISM", "1")]);
    assert_ne!(status, Some(0), "twice each, the runs differ:\n{said}");
    assert!(said.contains("seed 0x1 ran twice and the two runs differ"), "{said}");
    assert!(said.contains("decided outside the world"), "{said}");
}

#[test]
fn a_sweep_its_wall_limit_cuts_fails_naming_the_seeds_that_ran() {
    let said = caught(|| Scenario::from_yaml("world: { threads: { seeds: 1000000, wall_limit: 200ms } }\nchecks: { joined: 2 }").each_seed(two_yielders));
    assert!(said.contains("the wall limit (200ms) ended the sweep"), "{said}");
    assert!(said.contains("of 1000000 seeds ran"), "{said}");
    assert!(said.contains("world.threads.wall_limit"), "the report names the key:\n{said}");
}

#[test]
fn the_real_time_bounds_are_keys_of_the_threads_and_refuse_zero() {
    Scenario::from_yaml("world: { threads: { seeds: 2, stall_after: 20s, still_after: 2min, wall_limit: 120s } }\nchecks: { joined: 2 }").each_seed(two_yielders);
    for key in ["stall_after", "still_after", "wall_limit"] {
        let said = caught(|| Scenario::from_yaml(&format!("world: {{ threads: {{ {key}: 0s }} }}")).each_seed(two_yielders));
        assert!(said.contains(&format!("world.threads.{key}: above zero")), "{key}:\n{said}");
    }
    let said = caught(|| Scenario::from_yaml("world: { threads: { stall: 20s } }").each_seed(two_yielders));
    assert!(said.contains("expected one of seeds, seed, cycles, max_unyielding, stall_after, still_after, wall_limit"), "{said}");
}

/// A value a world thread sends to an async task: the slot and the task's waker.
#[derive(Default)]
struct Handoff {
    value: Option<u32>,
    waker: Option<Waker>,
}

/// Waits for the value `handoff` is sent.
fn received(handoff: &Arc<StdMutex<Handoff>>) -> impl Future<Output = u32> + use<> {
    let handoff = Arc::clone(handoff);
    poll_fn(move |cx| {
        let mut h = handoff.lock().expect("not poisoned");
        match h.value.take() {
            Some(v) => Poll::Ready(v),
            None => {
                h.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    })
}

/// An async body in a scheduled run: its main task awaits a value a world thread sends at 1 s,
/// beside a task whose timer is at 10 s. The task is polled at 1 s, with no stall report, and
/// the pending task is dropped at the body's end.
fn executor_wake(s: Scenario) {
    let w = s.world();
    Sim::run_in(&w, async |sim| {
        // The sim's world is the run's: `sim.world()` answers `w`.
        let w = sim.world();
        let handoff = Arc::new(StdMutex::new(Handoff::default()));
        let (theirs, sent) = (w.clone(), Arc::clone(&handoff));
        let mut sender = w
            .threads()
            .spawn("sender", move || {
                let clock = theirs.clock();
                clock.sleep_by(clock.now() + Duration::from_secs(1));
                let waker = {
                    let mut h = sent.lock().expect("not poisoned");
                    h.value = Some(4500);
                    h.waker.take()
                };
                if let Some(waker) = waker {
                    waker.wake();
                }
            })
            .expect("a thread");
        let clock = sim.clock();
        let started = clock.now();
        let late = clock.clone();
        let _timer = sim.spawn(async move { late.sleep_by_async(started + Duration::from_secs(10)).await });
        let strike = received(&handoff).await;
        assert_eq!((strike, clock.now() - started), (4500, Duration::from_secs(1)));
        w.threads().join_by(&mut sender, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
        sim.advance(Duration::from_secs(2)).await;
        assert_eq!(clock.now() - started, Duration::from_secs(3));
    });
    s.check("received", &true);
}

#[test]
fn an_async_body_in_a_scheduled_run_is_polled_when_a_world_thread_wakes_it() {
    Scenario::from_yaml("world: { threads: { seeds: 30 }, clock: { at: 0 } }\nchecks: { received: true }").each_seed(executor_wake);
}
