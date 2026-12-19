//! What a wait costs on a scheduled run, and at which instant it ends: how often a thread that
//! polls looks, beside threads that wait in other ways, and that time never passes one with
//! something left to see. Each count is of looks or points, which a seed fixes.

use core::{
    sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::SeqCst},
    time::Duration,
};
use std::{net::SocketAddr, path::Path, sync::Arc};

use cleantest_sim::{
    SimWorld,
    scheduled::{RunEnded, RunReport, RunSettings, Stopped},
};
use worldports::{Clock as _, Fs as _, Interest, Net as _, Os as _, Threads as _, Timestamp, WallClockId, Watched, World as _};

const PORT: u16 = 7000;
const OTHER: u16 = 7100;

type Job = Box<dyn FnOnce(SimWorld) + Send>;

fn us(n: u64) -> Timestamp {
    Timestamp::from_nanos(n * 1_000)
}

fn at(port: u16) -> SocketAddr {
    ([127, 0, 0, 1], port).into()
}

fn job(f: impl FnOnce(SimWorld) + Send + 'static) -> Job {
    Box::new(f)
}

/// A run of `jobs`, a thread each; the run's own thread joins them.
fn run(seed: u64, jobs: Vec<Job>) -> RunReport {
    run_with(&RunSettings::seeded(seed), jobs)
}

fn run_with(settings: &RunSettings, jobs: Vec<Job>) -> RunReport {
    SimWorld::new().run_scheduled(settings, move |w| {
        let start = |job: Job| {
            let theirs = w.clone();
            w.threads().spawn("job", move || job(theirs)).expect("a thread")
        };
        for mut thread in jobs.into_iter().map(start).collect::<Vec<_>>() {
            w.threads().join_by(&mut thread, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
        }
    })
}

fn finished(seed: u64, jobs: Vec<Job>) -> RunReport {
    let ran = run(seed, jobs);
    assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    ran
}

/// Receives ten datagrams by asking for them again and again, and counts how often it asks.
fn ask(w: &SimWorld, looks: &AtomicU64) {
    let socket = w.net().udp_bind(at(PORT), &[]).expect("a socket");
    let (mut came, mut buf) = (0, [0; 8]);
    while came < 10 {
        looks.fetch_add(1, SeqCst);
        if w.net().recv_from(&socket, &mut buf).expect("a look").is_some() {
            came += 1;
        }
    }
}

/// Sends those ten, a millisecond apart.
fn send(w: &SimWorld) {
    let socket = w.net().udp_bind(at(0), &[]).expect("a socket");
    for n in 1..=10 {
        w.clock().sleep_by(us(n * 1_000));
        w.net().send_to(&socket, b"x", at(PORT)).expect("sent");
    }
}

/// The looks ten datagrams cost their poller, beside `others`.
fn looks_beside(others: Vec<Job>) -> u64 {
    let looks = Arc::new(AtomicU64::new(0));
    let counted = Arc::clone(&looks);
    let mut jobs = vec![job(move |w| ask(&w, &counted)), job(|w| send(&w))];
    jobs.extend(others);
    finished(1, jobs);
    looks.load(SeqCst)
}

#[test]
fn a_thread_blocked_in_a_poll_costs_a_poller_nothing() {
    let alone = looks_beside(Vec::new());
    let beside = looks_beside(vec![job(|w| {
        let socket = w.net().udp_bind(at(OTHER), &[]).expect("a socket");
        assert_eq!(w.net().poll_by(&socket, Interest::READABLE, us(50_000)).expect("a wait"), None);
    })]);
    println!("ten datagrams: {alone} looks; beside a blocked poll: {beside}");
    assert!(beside <= 2 * alone, "{beside} looks, {alone} without the blocked thread");
}

#[test]
fn a_thread_that_read_the_clock_and_blocked_holds_no_time_back() {
    let points = |reads: bool| {
        let first = job(move |w| {
            if reads {
                let _ = w.clock().now();
            }
            let theirs = w.clone();
            let mut poller = w.threads().spawn("poller", move || ask(&theirs, &AtomicU64::new(0))).expect("a thread");
            w.threads().join_by(&mut poller, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
        });
        finished(1, vec![first, job(|w| send(&w))]).points
    };
    let (without, with) = (points(false), points(true));
    println!("a join of a poller: {without} points; after a read of the clock: {with}");
    assert!(with <= 2 * without, "{with} points, {without} without the read");
}

#[test]
fn a_thread_acts_after_a_thousand_spins_however_many_events_come() {
    let acted = Arc::new(AtomicU64::new(0));
    let theirs = Arc::clone(&acted);
    let spins = job(move |w| {
        for _ in 0..1_000 {
            w.threads().spin_hint();
        }
        theirs.store(w.clock().now_unobserved().as_nanos(), SeqCst);
    });
    let row = job(|w| (1..=2_000).for_each(|n| w.clock().sleep_by(us(n * 100))));
    finished(1, vec![spins, row]);
    let acted = acted.load(SeqCst);
    println!("acted at {acted} ns");
    assert!(acted < us(100_000).as_nanos(), "{acted}");
}

/// A thread that leaves its loop after any number of looks and writes a file, then goes on
/// spinning: the one that waits for the file sees it at the instant it was written.
#[test]
fn what_a_spinner_does_when_it_leaves_its_loop_is_seen_at_once() {
    for looks in (100..420).step_by(3) {
        for seed in 1..=3 {
            let (wrote, saw, gone) = (Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicBool::new(false)));
            let (wrote_at, over) = (Arc::clone(&wrote), Arc::clone(&gone));
            let writer = job(move |w| {
                (0..looks).for_each(|_| w.threads().spin_hint());
                wrote_at.store(w.clock().now_unobserved().as_nanos(), SeqCst);
                w.fs().write(Path::new("/file"), b"x").expect("written");
                while !over.load(SeqCst) {
                    w.threads().spin_hint();
                }
            });
            let saw_at = Arc::clone(&saw);
            let reader = job(move |w| {
                while w.fs().read(Path::new("/file")).is_err() {
                    w.threads().spin_hint();
                }
                saw_at.store(w.clock().now_unobserved().as_nanos(), SeqCst);
                gone.store(true, SeqCst);
            });
            let beat = job(|w| (1..=20).for_each(|n| w.clock().sleep_by(us(n * 1_000))));
            finished(seed, vec![writer, reader, beat]);
            assert_eq!(saw.load(SeqCst), wrote.load(SeqCst), "{looks} looks, seed {seed}");
        }
    }
}

#[test]
fn a_loop_on_the_wall_clock_ends_near_its_instant() {
    let ended = Arc::new(AtomicU64::new(0));
    let theirs = Arc::clone(&ended);
    let waits = job(move |w| {
        let until = w.os().clock_gettime(WallClockId::Realtime) + Duration::from_millis(5);
        while w.os().clock_gettime(WallClockId::Realtime) < until {
            w.threads().spin_hint();
        }
        theirs.store(w.clock().now_unobserved().as_nanos(), SeqCst);
    });
    finished(1, vec![waits, job(|w| w.clock().sleep_by(us(1_000_000)))]);
    let ended = ended.load(SeqCst);
    println!("five milliseconds by the wall clock ended at {ended} ns");
    assert!((us(5_000).as_nanos()..us(6_000).as_nanos()).contains(&ended), "{ended}");
}

/// The thread that waits on a word by its name, the one that stores it plainly after it has looked
/// in vain as well, and a late event: the word is seen at the instant it is stored.
#[test]
fn a_plain_store_to_a_named_word_is_seen_at_once() {
    for looks in (1..600).step_by(7) {
        let (word, stored, saw) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU64::new(0)), Arc::new(AtomicU64::new(0)));
        let (theirs, stored_at) = (Arc::clone(&word), Arc::clone(&stored));
        let stores = job(move |w| {
            (0..looks).for_each(|_| w.threads().spin_hint());
            stored_at.store(w.clock().now_unobserved().as_nanos(), SeqCst);
            theirs.store(1, SeqCst);
            (0..600).for_each(|_| w.threads().spin_hint());
        });
        let saw_at = Arc::clone(&saw);
        let waits = job(move |w| {
            let done = || (word.load(SeqCst) == 1).then_some(());
            w.os().spin_until_by(&[Watched::from(&*word)], us(90_000), done).expect("stored");
            saw_at.store(w.clock().now_unobserved().as_nanos(), SeqCst);
        });
        let beat = job(|w| (1..=80).for_each(|n| w.clock().sleep_by(us(n * 1_000))));
        finished(1, vec![stores, waits, beat]);
        assert_eq!(saw.load(SeqCst), stored.load(SeqCst), "{looks} looks");
    }
}

/// `done` finds nothing, passes a point where another thread stores the word, and the wait still
/// learns of it: nothing else would wake it.
#[test]
fn a_store_at_a_point_inside_done_is_not_lost() {
    for seed in 1..=100 {
        let word = Arc::new(AtomicU32::new(0));
        let theirs = Arc::clone(&word);
        let waits = job(move |w| {
            let done = || {
                let found = word.load(SeqCst);
                w.threads().yield_now();
                (found == 1).then_some(())
            };
            w.os().spin_until_by(&[Watched::from(&*word)], Timestamp::MAX, done).expect("stored");
        });
        let stores = job(move |w| {
            w.threads().yield_now();
            theirs.store(1, SeqCst);
        });
        finished(seed, vec![waits, stores]);
    }
}

#[test]
fn a_wait_on_words_ends_at_its_deadline_and_asks_once_more() {
    let asked = Arc::new(AtomicU64::new(0));
    let theirs = Arc::clone(&asked);
    let waits = job(move |w| {
        let word = AtomicU64::new(0);
        let done = || {
            theirs.fetch_add(1, SeqCst);
            None::<()>
        };
        assert_eq!(w.os().spin_until_by(&[Watched::from(&word)], us(5_500), done), None);
        assert_eq!(w.clock().now_unobserved(), us(5_500));
        assert_eq!(w.os().spin_wait64_by(&word, 0, us(7_250)), None);
        assert_eq!(w.clock().now_unobserved(), us(7_250));
    });
    let beat = job(|w| (1..=20).for_each(|n| w.clock().sleep_by(us(n * 1_000))));
    finished(1, vec![waits, beat]);
    assert_eq!(asked.load(SeqCst), 2, "as it began, and at its deadline");
}

#[test]
fn a_wait_on_a_word_that_nobody_stores_is_a_deadlock() {
    let ran = run(
        1,
        vec![job(|w| {
            let _ = w.os().spin_wait_by(&AtomicU32::new(0), 0, Timestamp::MAX);
        })],
    );
    let RunEnded::Stopped { kind: Stopped::Deadlock, report, .. } = ran.end else {
        panic!("{:?}", ran.end)
    };
    assert!(report.contains("waiting for a change of a word"), "{report}");
}

#[test]
fn threads_that_poll_for_what_never_comes_are_a_livelock() {
    let polls = || {
        job(|w| {
            loop {
                w.threads().spin_hint();
            }
        })
    };
    let mut settings = RunSettings::seeded(1);
    settings.rule.stuck_after = 10_000;
    let ran = run_with(&settings, vec![polls(), polls(), polls()]);
    assert!(matches!(ran.end, RunEnded::Stopped { kind: Stopped::Livelock, .. }), "{:?}", ran.end);
}
