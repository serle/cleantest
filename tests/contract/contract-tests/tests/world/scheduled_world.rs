//! What a world in a scheduled run gives the steps: a clock whose every reading is a scheduling
//! point, random bytes the seed changes, and faults that act in one process of the run.

use std::{
    collections::BTreeSet,
    sync::{Mutex, PoisonError},
    time::Duration,
};

use cleantest_contract::{
    ChildOutcome, SimClock, SimWorld,
    scheduled::{RunEnded, RunReport, RunSettings, Sweep},
    verb,
};
use worldports::prelude::*;

use crate::support::{caught, expect, world_from};

fn ran(seed: u64, steps: fn(SimWorld)) -> RunReport {
    let ran = SimWorld::new().run_scheduled(&RunSettings::seeded(seed), steps);
    assert_eq!(ran.end, RunEnded::Finished, "{:?}", ran.end);
    ran
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn a_loop_that_waits_on_the_world_s_clock_by_its_plain_now_ends() {
    let ended = ran(1, |w| {
        let until = w.clock().now() + Duration::from_millis(3);
        while w.clock().now() < until {
            w.threads().spin_hint();
        }
    });
    assert!(ended.elapsed >= Duration::from_millis(3), "{:?}", ended.elapsed);
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn the_clock_s_plain_now_and_the_trait_s_are_one_call() {
    let plain = ran(1, |w| assert!(w.clock().now() <= w.clock().now()));
    let through_the_trait = ran(1, |w| assert!(Clock::now(&w.clock()) <= Clock::now(&w.clock())));
    assert_eq!(plain.points, through_the_trait.points);
    assert!(plain.points > ran(1, |_| {}).points);
}

/// The test's own thread reads its clock at no cost to anyone: time stands where it was put.
#[test]
fn off_a_run_the_clock_reads_where_it_was_put() {
    let clock = SimClock::at_zero();
    clock.advance(Duration::from_secs(3));
    for _ in 0..100_000 {
        assert_eq!(clock.now().to_string(), "t+3s");
    }
}

/// What the runs of the test below drew.
static DRAWN: Mutex<Vec<[u8; 16]>> = Mutex::new(Vec::new());

fn draw(w: &SimWorld) {
    let mut bytes = [0; 16];
    w.random().fill(&mut bytes).expect("a draw");
    DRAWN.lock().unwrap_or_else(PoisonError::into_inner).push(bytes);
}

#[verb]
fn draws(w: SimWorld) {
    draw(&w);
}

fn named(test: &str) -> SimWorld {
    world_from("{}", test).expect("a world")
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn the_seed_of_a_run_changes_its_random_bytes_and_only_the_seed_does() {
    let drawn = |seed: Option<u64>| {
        let w = named("draws");
        match seed {
            Some(seed) => {
                let steps = |w: SimWorld| {
                    draw(&w);
                    assert!(matches!(w.child("other").spawn(draws).wait(), ChildOutcome::Exited(_)));
                };
                assert_eq!(w.run_scheduled(&RunSettings::seeded(seed), steps).end, RunEnded::Finished);
            }
            None => draw(&w),
        }
        core::mem::take(&mut *DRAWN.lock().unwrap_or_else(PoisonError::into_inner))
    };
    let seeds: Vec<_> = (0..8).map(|seed| drawn(Some(seed))).collect();
    let apart: BTreeSet<_> = seeds.iter().flatten().collect();
    assert_eq!(apart.len(), 16, "eight seeds, two processes each: {seeds:?}");
    assert_eq!(drawn(Some(5)), seeds[5]);
    assert_eq!(drawn(None), drawn(None));
    assert_eq!(drawn(None)[0][..4], OUTSIDE, "a world outside a run draws as ever");
}

/// What a world of the test `draws` draws first outside a run.
const OUTSIDE: [u8; 4] = [235, 216, 199, 0];

/// Writes a price twice; answers the errno of each refusal.
#[verb]
fn write_twice(w: SimWorld) -> Vec<i32> {
    let wrote = ["4800", "4810"].map(|price| w.fs().write("/price", price));
    wrote.into_iter().filter_map(|r| r.err()?.raw_os_error()).collect()
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn a_fault_of_one_process_of_a_run_counts_and_fails_its_calls_alone() {
    let world = || world_from("faults: { fs.write: { fail: EIO, of: writer, nth: 2 } }", "one-process").expect("a world");
    SimWorld::sweep(&Sweep::seeds(20), world, |w| {
        w.fs().write("/price", "4790").expect("the test's own call");
        let (writer, reader) = (w.child("writer").spawn(write_twice), w.child("reader").spawn(write_twice));
        let refused = |c: ChildOutcome| if let ChildOutcome::Exited(v) = c { format!("{v:?}") } else { panic!("{c:?}") };
        let (writer, reader) = (refused(writer.wait()), refused(reader.wait()));
        assert_ne!(writer, reader, "the writer alone was refused");
        let lines = w.journal().lines();
        let failed: Vec<_> = lines.iter().filter(|l| l.contains("EIO")).collect();
        assert!(failed.len() == 1 && failed[0].starts_with("writer.fs.write"), "{lines:?}");
    });
}

/// A process inside a run ends in the journal as a real one does.
#[test]
#[cfg_attr(miri, ignore = "starts child processes")]
fn the_journal_tells_a_process_s_end_alike_in_both_kinds() {
    let ends = |w: &SimWorld| {
        assert!(matches!(w.child("writer").spawn(write_twice).wait(), ChildOutcome::Exited(_)));
        let idle = w.child("idle").park_at("fs.write").spawn(write_twice);
        idle.kill();
        assert!(matches!(idle.wait(), ChildOutcome::Signalled(_)));
        let lines = w.journal().lines();
        let ended = lines
            .into_iter()
            .filter(|l| l.starts_with("process.ended"))
            .map(|l| l.split(" @").next().unwrap_or_default().to_owned());
        assert_eq!(ended.collect::<Vec<_>>(), ["process.ended writer exited 0", "process.ended idle signalled SIGKILL"]);
    };
    ends(&SimWorld::new());
    let inside = SimWorld::new().run_scheduled(&RunSettings::seeded(1), move |w| ends(&w));
    assert_eq!(inside.end, RunEnded::Finished, "{:?}", inside.end);
}

#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn a_failure_with_no_scenario_names_no_key_to_keep() {
    let said = caught(|| SimWorld::each_seed(1, |_| panic!("no quote for SPX")));
    expect(&said).contains_substring("replay:");
    assert!(!said.contains("world.threads.seed"), "{said}");
}
