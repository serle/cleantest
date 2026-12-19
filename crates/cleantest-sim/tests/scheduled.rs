//! Scheduled runs through the crate's own surface: seeds, reports and replay.

use core::{sync::atomic::Ordering::SeqCst, time::Duration};
use std::sync::Arc;

use cleantest_sim::{
    SimWorld,
    scheduled::{ReplayError, RunEnded, RunSettings, StepGrowth, Stopped},
};
use worldports::{AtomicWord as _, Clock as _, Net as _, Threads, Timestamp, World};

type Atomic = <<SimWorld as World>::Threads as Threads>::Atomic<u64>;

/// A lost update: two threads read a counter, yield, and store what they read plus one.
fn lost_update(w: SimWorld) {
    let t = w.threads();
    let count = Arc::new(Atomic::new(0));
    let mut workers = Vec::new();
    for name in ["a", "b"] {
        let (theirs, count) = (w.clone(), Arc::clone(&count));
        workers.push(
            t.spawn(name, move || {
                let seen = count.load(SeqCst);
                theirs.threads().yield_now();
                count.store(seen + 1, SeqCst);
            })
            .expect("a thread"),
        );
    }
    for mut worker in workers {
        t.join_by(&mut worker, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
    }
    assert_eq!(count.load(SeqCst), 2, "an update was lost");
}

#[test]
fn some_seed_finds_the_lost_update_and_its_schedule_replays_it() {
    let mut found = None;
    for seed in 1..=200 {
        let ran = SimWorld::new().run_scheduled(&RunSettings::seeded(seed), lost_update);
        if let RunEnded::Panicked(payload) = &ran.end {
            assert!(payload.contains("an update was lost"), "{payload}");
            found = Some(ran);
            break;
        }
    }
    let failed = found.expect("one of 200 seeds interleaves the two updates");
    let replayed = SimWorld::new().replay_scheduled(&failed.schedule, &RunSettings::seeded(0).rule, lost_update).expect("the same rule");
    assert_eq!((replayed.seed, &replayed.end, replayed.points), (failed.seed, &failed.end, failed.points));
    assert_eq!(replayed.schedule, failed.schedule, "a replay records the schedule it replayed");
}

#[test]
fn one_seed_is_one_run() {
    let settings = RunSettings::seeded(11);
    let a = SimWorld::new().run_scheduled(&settings, lost_update);
    let b = SimWorld::new().run_scheduled(&settings, lost_update);
    assert_eq!(a.schedule, b.schedule);
}

#[test]
fn a_replay_under_another_time_rule_is_refused_by_the_field_that_differs() {
    let ran = SimWorld::new().run_scheduled(&RunSettings::seeded(3), |_| {});
    let mut other = RunSettings::seeded(0).rule;
    other.step_growth = StepGrowth::Half;
    let refused = SimWorld::new().replay_scheduled(&ran.schedule, &other, |_| {}).expect_err("another rule");
    assert!(matches!(refused, ReplayError::TimeRuleDiffers { .. }));
    assert!(refused.to_string().contains("step_growth"), "{refused}");
}

#[test]
fn a_sleep_takes_no_real_time_and_all_of_its_simulated_time() {
    let began = std::time::Instant::now();
    let ran = SimWorld::new().run_scheduled(&RunSettings::seeded(1), |w| {
        let clock = w.clock();
        let start = clock.now();
        clock.sleep_by(start.checked_add(Duration::from_secs(600)).expect("in range"));
        assert_eq!(clock.now().saturating_since(start), Duration::from_secs(600));
    });
    assert_eq!(ran.end, RunEnded::Finished);
    assert_eq!(ran.elapsed, Duration::from_secs(600));
    assert!(began.elapsed() < Duration::from_secs(30));
}

#[test]
fn two_locks_taken_in_opposite_orders_deadlock_under_some_seed_with_the_cycle_named() {
    let crossed = |w: SimWorld| {
        let t = w.threads();
        let locks = Arc::new((t.mutex(0_u32), t.mutex(0_u32)));
        let (theirs, held) = (w.clone(), Arc::clone(&locks));
        let mut other = t
            .spawn("other", move || {
                let t = theirs.threads();
                let _b = t.lock_by(&held.1, Timestamp::MAX).expect("the second lock");
                t.yield_now();
                let _a = t.lock_by(&held.0, Timestamp::MAX).expect("the first lock");
            })
            .expect("a thread");
        {
            let _a = t.lock_by(&locks.0, Timestamp::MAX).expect("the first lock");
            t.yield_now();
            let _b = t.lock_by(&locks.1, Timestamp::MAX).expect("the second lock");
        }
        t.join_by(&mut other, Timestamp::MAX).expect("joined");
    };
    let stopped = (1..=200).find_map(|seed| match SimWorld::new().run_scheduled(&RunSettings::seeded(seed), crossed).end {
        RunEnded::Stopped { kind, report, threads } => Some((kind, report, threads)),
        _ => None,
    });
    let (kind, report, threads) = stopped.expect("one of 200 seeds crosses the locks");
    assert_eq!(kind, Stopped::Deadlock);
    assert!(report.contains("cycle") && report.contains("`other`") && report.contains("`main`"), "{report}");
    let names: Vec<&str> = threads.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["main", "other"]);
    assert!(threads.iter().all(|(_, call)| call == "threads.lock_by"), "{threads:?}");
}

#[test]
fn a_loop_that_lets_no_time_move_is_stopped_by_the_real_time_it_took() {
    let mut settings = RunSettings::seeded(1);
    settings.still_after = Duration::from_millis(50);
    let ran = SimWorld::new().run_scheduled(&settings, |w| {
        let t = w.threads();
        let never = Atomic::new(0);
        let mut loader = t.spawn("loader", move || while never.load(SeqCst) == 0 {}).expect("a thread");
        drop(t.join_by(&mut loader, Timestamp::MAX));
    });
    let RunEnded::Stopped { kind, report, threads } = ran.end else { panic!("{:?}", ran.end) };
    assert_eq!(kind, Stopped::Standstill, "{report}");
    assert!(report.contains("time has not moved"), "{report}");
    assert!(threads.iter().any(|(name, _)| name == "loader"), "{threads:?}");
}

#[test]
fn each_seed_runs_every_seed_and_passes() {
    SimWorld::each_seed(25, |w| {
        let t = w.threads();
        let theirs = w.clone();
        let mut sleeper = t
            .spawn("sleeper", move || {
                let clock = theirs.clock();
                clock.sleep_by(clock.now().checked_add(Duration::from_millis(5)).expect("in range"));
            })
            .expect("a thread");
        assert!(t.join_by(&mut sleeper, Timestamp::MAX).expect("joined").is_some());
    });
}

/// A loop of waits whose deadline has already come is a loop of polls: it cannot hold time,
/// and the sleeper beside it wakes at its second.
#[test]
fn a_zero_timeout_poll_beside_a_sleeper_reaches_the_sleepers_deadline() {
    let ran = SimWorld::new().run_scheduled(&RunSettings::seeded(5), |w| {
        let t = w.threads();
        let done = Arc::new(Atomic::new(0));
        let (theirs, set) = (w.clone(), Arc::clone(&done));
        let mut sleeper = t
            .spawn("sleeper", move || {
                let clock = theirs.clock();
                clock.sleep_by(clock.now().checked_add(Duration::from_secs(1)).expect("in range"));
                set.store(1, SeqCst);
            })
            .expect("a thread");
        while done.load(SeqCst) == 0 {
            assert_eq!(t.park_by(w.clock().now()), None, "nobody unparks this thread");
        }
        t.join_by(&mut sleeper, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
    });
    assert_eq!(ran.end, RunEnded::Finished);
    assert!(ran.elapsed >= Duration::from_secs(1), "{:?}", ran.elapsed);
}

/// The same as a receive: `while !done { rx.recv_by(now) }` beside a sleeper (a sequenced
/// packet's receive, which the world serves). Each receive
/// whose deadline is the present answers at once and is a spin point, so the poller is waiting
/// after `idle_after` of them, and time goes to the sleeper's deadline.
#[test]
fn a_receive_by_now_in_a_loop_beside_a_sleeper_reaches_the_sleepers_deadline() {
    let ran = SimWorld::new().run_scheduled(&RunSettings::seeded(9), |w| {
        let (_tx, rx) = w.net().unix_seqpacket_pair().expect("a pair");
        let done = Arc::new(Atomic::new(0));
        let (theirs, set) = (w.clone(), Arc::clone(&done));
        let mut sleeper = w
            .threads()
            .spawn("sleeper", move || {
                let clock = theirs.clock();
                clock.sleep_by(clock.now().checked_add(Duration::from_secs(1)).expect("in range"));
                set.store(1, SeqCst);
            })
            .expect("a thread");
        let mut buf = [0_u8; 16];
        let mut polls = 0_u64;
        while done.load(SeqCst) == 0 {
            let got = w.net().recv_fds_by(&rx, &mut buf, 0, w.clock().now()).expect("a receive");
            assert!(got.is_none(), "nothing is sent");
            polls += 1;
        }
        w.threads().join_by(&mut sleeper, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
        assert!(polls > 1, "it polled");
    });
    assert_eq!(ran.end, RunEnded::Finished, "{:?}", ran.end);
    assert!(ran.elapsed >= Duration::from_secs(1), "{:?}", ran.elapsed);
}

/// Three storing pollers that rotate on one lock, beside a ticker whose wakes cut every forced
/// move: the lock's next holder is drawn from the seed, and under every seed time still
/// reaches the sleeper's deadline.
#[test]
fn three_pollers_on_one_lock_beside_a_ticker_do_not_hold_time() {
    fn convoy(w: SimWorld) {
        let t = w.threads();
        let done = Arc::new(Atomic::new(0));
        let lock = Arc::new(t.mutex(0_u64));
        let mut joined = Vec::new();
        for name in ["p1", "p2", "p3"] {
            let (theirs, done, lock) = (w.clone(), Arc::clone(&done), Arc::clone(&lock));
            joined.push(
                t.spawn(name, move || {
                    let t = theirs.threads();
                    while done.load(SeqCst) == 0 {
                        *t.lock_by(&lock, Timestamp::MAX).expect("the lock") += 1;
                        t.yield_now();
                    }
                })
                .expect("a thread"),
            );
        }
        let (theirs, ticking) = (w.clone(), Arc::clone(&done));
        joined.push(
            t.spawn("ticker", move || {
                let clock = theirs.clock();
                while ticking.load(SeqCst) == 0 {
                    clock.sleep_by(clock.now().checked_add(Duration::from_micros(10)).expect("in range"));
                }
            })
            .expect("a thread"),
        );
        let clock = w.clock();
        clock.sleep_by(clock.now().checked_add(Duration::from_millis(3)).expect("in range"));
        done.store(1, SeqCst);
        for mut thread in joined {
            t.join_by(&mut thread, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
        }
    }
    for seed in 1..=100 {
        let mut settings = RunSettings::seeded(seed);
        settings.rule.idle_after = 2;
        settings.rule.force_after = 6;
        settings.rule.max_unyielding = 2_000_000;
        let ran = SimWorld::new().run_scheduled(&settings, convoy);
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
        assert!(ran.elapsed >= Duration::from_millis(3), "seed {seed}: {:?}", ran.elapsed);
    }
}
