//! Two machines in one run, each with a clock that is a little off: their worlds are joined to it
//! by hand.

use core::{
    future::Future as _,
    net::SocketAddr,
    num::NonZeroUsize,
    pin::pin,
    sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
    task::{Context, Poll, Waker},
    time::Duration,
};
use std::{
    format,
    sync::{Arc, Mutex},
    vec::Vec,
};

use worldports::{Clock as _, Event, EventfdFlags, Interest, Net as _, Os as _, PollEntry, RingConfig, Threads as _, Timestamp, Watched, World as _};

use crate::{
    RunnerWorld as _, SimClock, SimWorld, TestId, WorldDecl,
    clock::{RunTime, sim::pace::WallStep},
    sched::schedule::Rng,
    scheduled::{RunEnded, RunSettings, run_one},
};

const MS: Duration = Duration::from_millis(1);
const FAST: i32 = 200_000;
const SLOW: i32 = -200_000;

/// A machine's world, its clock `drift` parts in a billion fast.
fn machine(name: &str, drift: i32, decl: WorldDecl) -> SimWorld {
    let clock = SimClock::at_zero();
    clock.pace(drift, SimClock::at_zero().run_time(Timestamp::ZERO));
    SimWorld::build(decl, clock, TestId::new(name, None)).expect("a world")
}

/// Runs `body` as one run under `seed`, on a machine for each of `drifts`.
fn run(seed: u64, drifts: &[i32], body: impl FnOnce(&[SimWorld]) + Send + 'static) {
    let machines: Vec<_> = drifts.iter().enumerate().map(|(n, drift)| machine(&format!("clocks-{n}"), *drift, WorldDecl::default())).collect();
    let ran = run_one(&RunSettings::seeded(seed), &[], None, 0, &[], move || {
        for w in &machines {
            w.attach_scheduled();
        }
        body(&machines);
    });
    assert_eq!(ran.end, RunEnded::Finished, "seed {seed}: {:?}", ran.end);
}

fn after(w: &SimWorld, d: Duration) -> Timestamp {
    w.clock().now() + d
}

/// A wait on a machine until an instant of its clock, which nothing ends before.
type Waits = fn(&SimWorld, Timestamp);

/// Every wait that can end by its deadline alone.
const WAITS: [(&str, Waits); 12] = [
    ("sleep", |w, by| w.clock().sleep_by(by)),
    ("advance", |w, by| w.clock().advance_to(by)),
    ("park", |w, by| assert!(w.threads().park_by(by).is_none())),
    ("lock", |w, by| {
        let lock = w.threads().mutex(());
        let _held = w.threads().lock(&lock);
        assert!(w.threads().lock_by(&lock, by).is_none());
    }),
    ("condvar", |w, by| {
        let (lock, never) = (w.threads().mutex(()), w.threads().condvar());
        let held = w.threads().lock(&lock).expect("free");
        assert!(w.threads().condvar_wait_by(&never, held, by).is_none());
    }),
    ("barrier", |w, by| {
        let two = w.threads().barrier(NonZeroUsize::new(2).expect("two"));
        assert!(w.threads().barrier_wait_by(&two, by).is_none());
    }),
    ("futex", |w, by| assert!(w.os().futex_wait_by(&AtomicU32::new(0), 0, by).is_none())),
    ("spin", |w, by| {
        let word = AtomicU32::new(0);
        assert!(w.os().spin_until_by(&[Watched::from(&word)], by, || None::<()>).is_none());
    }),
    ("poll", |w, by| {
        let count = w.os().eventfd(0, EventfdFlags::empty()).expect("an eventfd");
        assert!(w.os().poll_by(&mut [PollEntry::new(&count, Interest::READABLE)], by).expect("polled").is_none());
    }),
    ("poller", |w, by| {
        let poller = w.os().poller_create().expect("a poller");
        assert!(w.os().poller_wait_by(&poller, &mut [Event::default()], by).expect("waited").is_none());
    }),
    ("ring", |w, by| {
        let config = RingConfig {
            entries: 8,
            recv_slots: 0,
            send_slots: 0,
            slot_len: 0,
            files: 1,
            ..RingConfig::default()
        };
        let mut ring = w.os().ring_setup(config).expect("a ring");
        assert!(w.os().ring_enter_by(&mut ring, 1, by).expect("entered").is_none());
    }),
    ("join", |w, by| {
        let theirs = w.clone();
        let mut late = w.threads().spawn("late", move || theirs.clock().sleep_by(by + MS)).expect("a thread");
        assert!(w.threads().join_by(&mut late, by).expect("joined").is_none());
    }),
];

/// A wait is over when its own machine's clock has reached the deadline, and a nanosecond later at
/// the most.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_wait_ends_by_the_clock_of_its_own_machine() {
    for (what, wait) in WAITS {
        run(1, &[FAST, SLOW], move |machines| {
            for w in machines {
                let by = after(w, MS * 100 + Duration::from_nanos(7));
                wait(w, by);
                let now = w.clock().now();
                assert!(now >= by && now <= by + Duration::from_nanos(1), "{what}: by {by}, over at {now}");
            }
        });
    }
}

/// What a part has due comes once, at its own instant, on a machine whose clock is off.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_timer_and_a_datagram_come_once_on_a_drifting_machine() {
    for seed in 1..=20 {
        run(seed, &[FAST, SLOW, 0], |machines| {
            for w in machines {
                let by = after(w, MS);
                let mut slept = pin!(w.clock().sleep_by_async(by));
                let mut looks = 0;
                while slept.as_mut().poll(&mut Context::from_waker(Waker::noop())) == Poll::Pending {
                    w.threads().spin_hint();
                    looks += 1;
                    assert!(looks < 100_000, "the timer never fires");
                }
                assert!(w.clock().now() >= by);

                let at = |port| SocketAddr::from(([127, 0, 0, 1], port));
                let (tx, rx) = (w.net().udp_bind(at(7000), &[]).expect("bound"), w.net().udp_bind(at(7001), &[]).expect("bound"));
                w.net().send_to(&tx, b"SPX", at(7001)).expect("sent");
                let mut came = 0;
                while w.net().poll_by(&rx, Interest::READABLE, after(w, MS)).expect("waited").is_some() {
                    came += usize::from(w.net().recv(&rx, &mut [0; 8]).expect("received").is_some());
                }
                assert_eq!(came, 1);
            }
        });
    }
}

/// The times at which each machine's clock ticks every millisecond, as the run orders them.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_fast_clock_gets_ahead_of_a_slow_one() {
    let order = Arc::new(Mutex::new(Vec::new()));
    let told = Arc::clone(&order);
    run(3, &[FAST, SLOW], move |machines| {
        let mut ticking: Vec<_> = machines
            .iter()
            .enumerate()
            .map(|(n, w)| {
                let (theirs, told) = (w.clone(), Arc::clone(&told));
                let ticks = move || {
                    for tick in 1..=3_000 {
                        theirs.clock().sleep_by(Timestamp::ZERO + MS * tick);
                        told.lock().expect("whole").push((n, tick));
                    }
                };
                w.threads().spawn("ticks", ticks).expect("a thread")
            })
            .collect();
        for (w, one) in machines.iter().zip(&mut ticking) {
            w.threads().join_by(one, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
        }
    });
    let order = order.lock().expect("whole");
    let place = |tick| order.iter().position(|o| *o == tick).expect("it ticked");
    // Four parts in ten thousand: the fast clock is a whole tick ahead after two and a half seconds.
    assert!(place((0, 2_000)) > place((1, 1_999)), "a tick ahead too early");
    assert!(place((0, 2_600)) < place((1, 2_599)), "never a tick ahead");
}

/// How many of 500 seeds find two holders of one lease of 100 ms, when the store waits for it
/// `wait` by its own clock before it grants the next.
fn two_holders(wait: Duration) -> u64 {
    let twice = Arc::new(AtomicU64::new(0));
    for seed in 1..=500 {
        let mut draws = Rng::new(seed);
        let drifts = [0; 2].map(|_| i32::try_from(draws.below(400_001)).expect("small") - 200_000);
        let twice = Arc::clone(&twice);
        run(seed, &drifts, move |machines| {
            let holds = Arc::new(AtomicBool::new(true));
            let (holder, still) = (machines[0].clone(), Arc::clone(&holds));
            let mut lease = machines[0]
                .threads()
                .spawn("holder", move || {
                    holder.clock().sleep_by(Timestamp::ZERO + MS * 100);
                    still.store(false, Ordering::SeqCst);
                })
                .expect("a thread");
            machines[1].clock().sleep_by(Timestamp::ZERO + wait);
            twice.fetch_add(holds.load(Ordering::SeqCst).into(), Ordering::SeqCst);
            machines[0].threads().join_by(&mut lease, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
        });
    }
    twice.load(Ordering::SeqCst)
}

/// A store that waits as long as the lease lasts, by its own clock, sometimes grants it twice; one
/// that allows for both clocks' error never does.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_lease_needs_room_for_the_error_of_both_clocks() {
    assert!(two_holders(MS * 100) > 100);
    assert_eq!(two_holders(MS * 100 + Duration::from_micros(41)), 0);
}

/// A step of the calendar time moves the date from its instant on, and no wait.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_step_of_the_wall_clock_moves_the_date_and_no_wait() {
    run(1, &[0, 0], |machines| {
        let w = &machines[0];
        let start = w.clock().wall_now();
        w.clock().step_wall(MS * 2, WallStep::Back(MS * 500));
        w.clock().step_wall(MS * 4, WallStep::Ahead(MS));
        for (ms, then) in [(1, start + MS), (2, start - MS * 498), (3, start - MS * 497), (5, start - MS * 494)] {
            let by = Timestamp::ZERO + MS * ms;
            w.clock().sleep_by(by);
            assert_eq!((w.clock().now(), w.clock().wall_now()), (by, then));
        }
        assert_eq!(machines[1].clock().wall_now(), start + MS * 5, "the other machine's date stays right");
    });
}

/// A machine that boots later counts from its boot, and its calendar time as if it never stopped.
#[test]
fn a_boot_starts_the_clock_again_and_not_the_date() {
    let clock = SimClock::at("2026-12-04T14:30:00Z");
    let start = clock.wall_now();
    clock.pace(0, clock.run_time(Timestamp::ZERO + MS * 40));
    assert_eq!(clock.machine_time(40_000_000), Timestamp::ZERO);
    assert_eq!(clock.machine_time(100_000_000), Timestamp::ZERO + MS * 60);
    assert_eq!(clock.run_time(Timestamp::ZERO + MS * 60).as_nanos(), 100_000_000);
    assert_eq!(clock.run_time(Timestamp::MAX), RunTime::NEVER);
    assert_eq!(clock.wall_now(), start + MS * 40);
}
