//! What polling costs on several machines of one run, and that a machine at rest neither misses
//! what happens on it nor holds up the others. Each count is of looks or points, which a seed
//! fixes.
//!
//! ```text
//!   machine a                  machine b                  the run's own thread
//!   pollers, and what          pollers: at rest, but      joins them all; what it does
//!   they wait for              for a glance each time     reaches every machine
//!                              time moves
//! ```

use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst};
use std::{boxed::Box, net::SocketAddr, path::Path, println, sync::Arc, vec, vec::Vec};

use worldports::{AtomicWord as _, Clock as _, Fs as _, Interest, Net as _, Os as _, Threads as _, Timestamp, World as _};

use super::{built, run_one};
use crate::{
    SimAtomic, SimWorld,
    scheduled::{RunEnded, RunReport, RunSettings, Stopped},
    several::{ClusterDecl, MachineDecl, SimCluster},
};

const NAMES: [&str; 5] = ["a", "b", "c", "d", "e"];
const PORT: u16 = 7000;

type Job = Box<dyn FnOnce(SimWorld) + Send>;

fn us(n: u64) -> Timestamp {
    Timestamp::from_nanos(n * 1_000)
}

fn at(port: u16) -> SocketAddr {
    ([127, 0, 0, 1], port).into()
}

fn now(w: &SimWorld) -> u64 {
    w.clock().now_unobserved().as_nanos()
}

fn job(f: impl FnOnce(SimWorld) + Send + 'static) -> Job {
    Box::new(f)
}

/// `count` sleeps in a row, each `every` microseconds long.
fn beat(count: u64, every: u64) -> Job {
    job(move |w| (1..=count).for_each(|n| w.clock().sleep_by(us(n * every))))
}

/// A run of `body` over `count` machines that nothing joins.
fn run_over(settings: &RunSettings, count: usize, body: impl FnOnce(&SimCluster) + Send + 'static) -> RunReport {
    let decl = ClusterDecl {
        machines: NAMES[..count].iter().map(|name| MachineDecl::named(name)).collect(),
        ..ClusterDecl::default()
    };
    let machines = built(decl);
    let names = machines.names().to_vec();
    run_one(settings, &names, move || {
        machines.attach();
        body(&machines);
    })
}

/// A run of `jobs`, a list for each machine and a thread for each job; `own` is what the run's own
/// thread does before it joins them.
fn run_with(settings: &RunSettings, jobs: Vec<Vec<Job>>, own: impl FnOnce(&SimCluster) + Send + 'static) -> RunReport {
    run_over(settings, jobs.len(), move |machines| {
        let mut started = Vec::new();
        for (name, jobs) in NAMES.iter().zip(jobs) {
            for job in jobs {
                let w = machines.machine(name).world();
                let theirs = w.clone();
                started.push((w.clone(), w.threads().spawn("job", move || job(theirs)).expect("a thread")));
            }
        }
        own(machines);
        for (w, mut thread) in started {
            w.threads().join_by(&mut thread, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
        }
    })
}

fn finished(seed: u64, jobs: Vec<Vec<Job>>) -> RunReport {
    let ran = run_with(&RunSettings::seeded(seed), jobs, |_| ());
    assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    ran
}

/// What the pollers of [`looks_an_event`] do between two looks.
#[derive(Clone, Copy)]
enum Loop {
    Plain,
    ReadsTheClock,
}

/// The looks that one event on the first of `machines` costs the pollers of each, beside `others`
/// there.
fn looks_an_event(machines: usize, how: Loop, others: impl Fn() -> Option<Job>, own: impl FnOnce(&SimCluster) + Send + 'static) -> u64 {
    // A loop on the clock takes some fifty times the looks.
    let (pollers, events) = match how {
        Loop::Plain => (4, 20),
        Loop::ReadsTheClock => (1, 8),
    };
    let (looks, over) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
    let poller = || {
        let (looks, over) = (Arc::clone(&looks), Arc::clone(&over));
        job(move |w| {
            while !over.load(SeqCst) {
                looks.fetch_add(1, SeqCst);
                if matches!(how, Loop::ReadsTheClock) {
                    let _ = w.clock().now();
                }
                w.threads().spin_hint();
            }
        })
    };
    let mut jobs: Vec<Vec<Job>> = (0..machines).map(|_| (0..pollers).map(|_| poller()).chain(others()).collect()).collect();
    let ends = Arc::clone(&over);
    jobs[0].push(job(move |w| {
        beat(events, 1_000)(w);
        ends.store(true, SeqCst);
    }));
    let ran = run_with(&RunSettings::seeded(1), jobs, own);
    assert_eq!(ran.end, RunEnded::Finished);
    looks.load(SeqCst) / events
}

#[test]
fn an_event_on_one_machine_costs_the_pollers_of_the_others_a_glance() {
    let looks = [1, 3, 5].map(|n| looks_an_event(n, Loop::Plain, || None, |_| ()));
    println!("plain pollers, looks an event on 1, 3, 5 machines: {looks:?}");
    assert!(looks[2] <= 2 * looks[0], "{looks:?}");
}

#[test]
fn an_event_costs_pollers_that_read_the_clock_their_own_steps_only() {
    let looks = [1, 3].map(|n| looks_an_event(n, Loop::ReadsTheClock, || None, |_| ()));
    println!("pollers that read the clock, looks an event on 1, 3 machines: {looks:?}");
    assert!(looks[1] <= 2 * looks[0], "{looks:?}");
}

/// Beside each machine's pollers one thread is blocked on a socket, and the run's own thread waits
/// for a program.
#[test]
fn who_is_blocked_on_a_condition_costs_the_pollers_nothing() {
    let blocked = || {
        Some(job(|w| {
            let socket = w.net().udp_bind(at(PORT), &[]).expect("a socket");
            assert_eq!(w.net().poll_by(&socket, Interest::READABLE, us(19_500)).expect("a wait"), None);
        }))
    };
    let waits = |machines: &SimCluster| {
        machines.start(NAMES[0], "sleeper", |w| w.clock().sleep_by(us(19_700))).wait();
    };
    let alone = looks_an_event(1, Loop::Plain, || None, |_| ());
    let beside = looks_an_event(5, Loop::Plain, blocked, waits);
    println!("plain pollers, looks an event: {alone}; on 5 machines beside blocked threads: {beside}");
    assert!(beside <= 2 * alone, "{beside} looks, {alone} alone");
}

/// On each of three machines a thread joins a poller: it costs no more for having read the clock.
#[test]
fn a_join_after_a_read_of_the_clock_holds_no_time_back() {
    let points = |reads: bool| {
        let machine = || {
            let joins = job(move |w| {
                if reads {
                    let _ = w.clock().now();
                }
                let arrived = Arc::new(AtomicBool::new(false));
                let (theirs, sees) = (w.clone(), Arc::clone(&arrived));
                let polls = move || {
                    while !sees.load(SeqCst) {
                        theirs.threads().spin_hint();
                    }
                };
                let mut poller = w.threads().spawn("poller", polls).expect("a thread");
                let its = w.clone();
                let sets = move || {
                    beat(10, 1_000)(its);
                    arrived.store(true, SeqCst);
                };
                let mut setter = w.threads().spawn("setter", sets).expect("a thread");
                for thread in [&mut poller, &mut setter] {
                    w.threads().join_by(thread, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
                }
            });
            vec![joins]
        };
        finished(1, (0..3).map(|_| machine()).collect()).points
    };
    let (without, with) = (points(false), points(true));
    println!("a join of a poller on 3 machines: {without} points; after a read of the clock: {with}");
    assert!(with <= 2 * without, "{with} points, {without} without the read");
}

/// The steps of a clock reader grow through the heartbeats of the other machines.
#[test]
fn the_heartbeats_of_others_do_not_shorten_a_clock_readers_steps() {
    let looks = |beats: usize| {
        let looks = Arc::new(AtomicU64::new(0));
        let counted = Arc::clone(&looks);
        let reads = job(move |w| {
            while w.clock().now() < us(50_000) {
                counted.fetch_add(1, SeqCst);
                w.threads().spin_hint();
            }
        });
        let mut jobs = vec![vec![reads]];
        // Each machine's own beat, so that no two fall together.
        jobs.extend((0..beats).map(|n| vec![beat(50, 1_000 + 7 * n as u64)]));
        finished(1, jobs);
        looks.load(SeqCst)
    };
    let (one, four) = (looks(1), looks(4));
    println!("a wait of 50 ms by the clock: {one} looks beside one heartbeat, {four} beside four");
    assert!(four <= 2 * one, "{four} looks, {one} beside one");
}

/// A poller whose every look is a change never looks idle, so only a forced move lets time go on;
/// the pollers at rest next door do not hold it up.
#[test]
fn a_machine_at_rest_does_not_hold_up_a_forced_move() {
    let over = Arc::new(AtomicBool::new(false));
    let (counts, polls, ends) = (Arc::clone(&over), Arc::clone(&over), over);
    let busy = job(move |w| {
        let looks = SimAtomic::<u64>::default();
        while !counts.load(SeqCst) {
            looks.fetch_add(1, SeqCst);
            w.threads().spin_hint();
        }
    });
    let idle = job(move |w| {
        while !polls.load(SeqCst) {
            w.threads().spin_hint();
        }
    });
    let later = job(move |w| {
        w.clock().sleep_by(us(1_500));
        ends.store(true, SeqCst);
    });
    finished(1, vec![vec![busy], vec![idle, later]]);
}

/// A flag that is stored plainly, by a thread that goes on working, is seen while it works: the
/// machine is awake as a whole, whatever its neighbour does.
#[test]
fn a_plain_flag_is_seen_while_its_setter_works_on() {
    for seed in 1..=20 {
        let (flag, saw) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (sees, says) = (Arc::clone(&flag), Arc::clone(&saw));
        let polls = job(move |w| {
            while !sees.load(SeqCst) {
                w.threads().spin_hint();
            }
            says.store(true, SeqCst);
        });
        let works = job(move |w| {
            let reads = |n| (0..n).for_each(|_| assert!(w.fs().read(Path::new("/none")).is_err()));
            reads(1_000);
            flag.store(true, SeqCst);
            reads(1_000);
            assert!(saw.load(SeqCst), "the flag was not seen while its setter worked, seed {seed}");
        });
        let neighbour = job(|w| (0..3_000).for_each(|_| w.fs().write(Path::new("/busy"), b"x").expect("written")));
        finished(seed, vec![vec![polls, works], vec![neighbour]]);
    }
}

#[test]
fn a_thread_acts_after_a_thousand_spins_beside_a_busy_neighbour() {
    let acted = Arc::new(AtomicU64::new(0));
    let theirs = Arc::clone(&acted);
    let spins = job(move |w| {
        (0..1_000).for_each(|_| w.threads().spin_hint());
        theirs.store(now(&w), SeqCst);
    });
    finished(1, vec![vec![spins], vec![beat(2_000, 100)]]);
    let acted = acted.load(SeqCst);
    println!("acted at {acted} ns");
    assert!(acted < us(100_000).as_nanos(), "{acted}");
}

/// A file is seen at the instant it is written, by a thread that had left its loop to do so.
#[test]
fn what_a_spinner_does_when_it_leaves_its_loop_is_seen_at_once() {
    for looks in (100..420).step_by(5) {
        let (wrote, saw, gone) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
        let (wrote_at, saw_at, over) = (Arc::clone(&wrote), Arc::clone(&saw), Arc::clone(&gone));
        let writer = job(move |w| {
            (0..looks).for_each(|_| w.threads().spin_hint());
            wrote_at.store(now(&w), SeqCst);
            w.fs().write(Path::new("/file"), b"x").expect("written");
            while !over.load(SeqCst) {
                w.threads().spin_hint();
            }
        });
        let reader = job(move |w| {
            while w.fs().read(Path::new("/file")).is_err() {
                w.threads().spin_hint();
            }
            saw_at.store(now(&w), SeqCst);
            gone.store(true, SeqCst);
        });
        finished(looks, vec![vec![writer, reader], vec![beat(20, 1_000)]]);
        assert_eq!(saw.load(SeqCst), wrote.load(SeqCst), "{looks} looks");
    }
}

/// A spin that passes two points a round ends at its deadline, though nothing of its machine is due
/// then and its glance goes to the point that looks at nothing.
#[test]
fn a_spin_of_two_points_ends_at_its_deadline() {
    for before in 0..4 {
        let waits = job(move |w| {
            (0..before).for_each(|_| w.threads().spin_hint());
            let done = || {
                w.threads().spin_hint();
                None::<()>
            };
            assert_eq!(w.os().spin_until_by(&[], us(5_000), done), None);
            assert_eq!(now(&w), us(5_000).as_nanos(), "{before} spins before");
        });
        finished(1, vec![vec![waits], vec![beat(20, 1_000)]]);
    }
}

/// Two machines work on, turn by turn, beside one that has come to rest: nobody waits behind a
/// thread that is not chosen.
#[test]
fn a_machine_that_comes_to_rest_is_in_nobodys_way() {
    let over = Arc::new(AtomicBool::new(false));
    let polls = || {
        let over = Arc::clone(&over);
        job(move |w| {
            while !over.load(SeqCst) {
                w.threads().spin_hint();
            }
        })
    };
    let turns = Arc::new([AtomicU64::new(0), AtomicU64::new(0)]);
    let works = |own: usize| {
        let (over, turns) = (Arc::clone(&over), Arc::clone(&turns));
        job(move |w| {
            for _ in 0..2_000 {
                w.threads().yield_now();
                let mine = turns[own].fetch_add(1, SeqCst) + 1;
                let theirs = turns[1 - own].load(SeqCst);
                assert!(mine <= theirs + 600, "{mine} turns of one, {theirs} of the other");
            }
            over.store(true, SeqCst);
        })
    };
    finished(1, vec![vec![polls(), polls()], vec![works(0)], vec![works(1)]]);
}

/// The run's own thread stores a word plainly: every machine's wait on it ends at that instant.
#[test]
fn a_word_the_runs_own_thread_stores_is_seen_on_every_machine() {
    let (word, stored) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU64::new(0)));
    let machine = || {
        let (word, stored) = (Arc::clone(&word), Arc::clone(&stored));
        let waits = job(move |w| {
            assert_eq!(w.os().spin_wait_by(&word, 0, us(90_000)), Some(1));
            assert_eq!(now(&w), stored.load(SeqCst));
        });
        vec![waits, beat(80, 1_000)]
    };
    let jobs = (0..3).map(|_| machine()).collect();
    let ran = run_with(&RunSettings::seeded(1), jobs, move |machines| {
        let w = machines.machine(NAMES[0]).world();
        (0..300).for_each(|_| w.threads().spin_hint());
        w.clock().sleep_by(us(2_500));
        stored.store(now(w), SeqCst);
        word.store(1, SeqCst);
    });
    assert_eq!(ran.end, RunEnded::Finished);
}

#[test]
fn machines_that_poll_for_what_never_comes_are_a_livelock() {
    let polls = || {
        job(|w| {
            loop {
                w.threads().spin_hint();
            }
        })
    };
    let mut settings = RunSettings::seeded(1);
    settings.rule.stuck_after = 10_000;
    let ran = run_with(&settings, (0..3).map(|_| vec![polls(), polls()]).collect(), |_| ());
    assert!(matches!(ran.end, RunEnded::Stopped { kind: Stopped::Livelock, .. }), "{:?}", ran.end);
}
