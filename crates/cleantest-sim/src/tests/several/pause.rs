//! A machine whose software stands still: what goes on meanwhile, and what its threads wake to.

use core::{
    sync::atomic::{AtomicU32, AtomicU64, Ordering::SeqCst},
    time::Duration,
};
use std::{net::SocketAddr, string::String, sync::Arc, vec};

use worldports::{AtomicWord as _, Clock as _, Interest, Net as _, Os as _, Readiness, Threads as _, Timestamp, Watched, World as _};

use super::{built, cluster, machine, run_one, run_over};
use crate::{
    ChildOutcome, SimAtomic, SimJoinHandle, SimWorld,
    scheduled::{RunEnded, RunReport, RunSettings, Stopped},
    several::{ClusterDecl, PowerOff, SimCluster},
};

const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

fn t(n: u64) -> Timestamp {
    Timestamp::ZERO + ms(n)
}

fn at(machine: u8, port: u16) -> SocketAddr {
    SocketAddr::from(([10, 0, 0, machine], port))
}

fn now(w: &SimWorld) -> Timestamp {
    w.clock().now_unobserved()
}

/// Machines `a` and `b` on one cable.
fn two() -> ClusterDecl {
    cluster(vec![machine("a", "{}"), machine("b", "{}")], "[ { cable: [a, b], latency: 10us } ]")
}

fn over(seed: u64, body: impl FnOnce(&SimCluster) + Send + 'static) -> RunReport {
    run_over(seed, two(), body)
}

fn finished(seed: u64, body: impl FnOnce(&SimCluster) + Send + 'static) -> RunReport {
    let ran = over(seed, body);
    assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    ran
}

/// A thread of `machine`.
fn on(machines: &SimCluster, machine: &str, f: impl FnOnce(&SimWorld) + Send + 'static) -> (SimWorld, SimJoinHandle<()>) {
    let w = machines.machine(machine).world();
    let its = w.clone();
    (w.clone(), w.threads().spawn("its", move || f(&its)).expect("a thread"))
}

fn join(threads: impl IntoIterator<Item = (SimWorld, SimJoinHandle<()>)>) {
    for (w, mut thread) in threads {
        w.threads().join_by(&mut thread, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
    }
}

/// Sleeps to 5 ms and pauses `b` for `lasts`.
fn pause_at_5(machines: &SimCluster, lasts: Option<Duration>) {
    machines.machine("a").world().clock().sleep_by(t(5));
    machines.pause("b", lasts);
}

/// Waits of every kind that end at 10 ms, the neighbour's thread among them: its ends then, and
/// those of the still machine at 50.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_wait_that_ends_meanwhile_is_over_when_the_machine_goes_on() {
    for seed in 1..=20 {
        finished(seed, |machines| {
            let word = Arc::new(SimAtomic::<u64>::default());
            let sees = Arc::clone(&word);
            let sleeps = on(machines, "b", |w| {
                w.clock().sleep_by(t(10));
                assert_eq!(now(w), t(50));
            });
            let spins = on(machines, "b", |w| {
                assert_eq!(w.os().spin_until_by(&[], t(10), || None::<()>), None);
                assert_eq!(now(w), t(50));
            });
            let watches = on(machines, "b", |w| {
                let word = AtomicU32::new(0);
                assert_eq!(w.os().spin_until_by(&[Watched::from(&word)], t(10), || None::<()>), None);
                assert_eq!(now(w), t(50));
            });
            let polls = on(machines, "b", move |w| {
                while sees.load(SeqCst) == 0 {
                    w.threads().spin_hint();
                }
                assert_eq!(now(w), t(50));
            });
            let neighbour = on(machines, "a", move |w| {
                w.clock().sleep_by(t(10));
                assert_eq!(now(w), t(10));
                word.store(1, SeqCst);
            });
            pause_at_5(machines, Some(ms(45)));
            join([sleeps, spins, watches, polls, neighbour]);
        });
    }
}

/// The kernel goes on taking datagrams: they came after the wait's deadline and are there all the same,
/// since a wait that timed out looks once more; and of many some found no room.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn the_kernel_of_a_still_machine_takes_datagrams_until_there_is_no_room() {
    finished(1, |machines| {
        let takes = on(machines, "b", |w| {
            let socket = w.net().udp_bind(at(2, 7000), &[]).expect("bound");
            assert_eq!(w.net().poll_by(&socket, Interest::READABLE, t(10)).expect("a wait"), Some(Readiness::READABLE));
            assert_eq!(now(w), t(50));
            let (mut came, mut buf) = (0, [0; 1400]);
            while w.net().recv_from(&socket, &mut buf).expect("received").is_some() {
                came += 1;
            }
            assert!(0 < came && came < 200, "{came} of 200 came");
        });
        let sends = on(machines, "a", |w| {
            w.clock().sleep_by(t(20));
            let socket = w.net().udp_bind(at(1, 7000), &[]).expect("bound");
            for _ in 0..200 {
                w.net().send_to(&socket, &[7; 1400], at(2, 7000)).expect("sent");
            }
        });
        pause_at_5(machines, Some(ms(45)));
        join([takes, sends]);
    });
}

/// A neighbour that works, and one that polls, go on as ever; the still machine's poller does not
/// look once.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn the_neighbours_go_on_and_the_still_machine_does_nothing() {
    finished(1, |machines| {
        let (over, looks) = (Arc::new(SimAtomic::<u64>::default()), Arc::new(AtomicU64::new(0)));
        let poller = |machine| {
            let (over, looks) = (Arc::clone(&over), Arc::clone(&looks));
            on(machines, machine, move |w| {
                while over.load(SeqCst) == 0 {
                    if machine == "b" {
                        looks.fetch_add(1, SeqCst);
                    }
                    w.threads().spin_hint();
                }
            })
        };
        let pollers = [poller("a"), poller("b")];
        pause_at_5(machines, None);
        let before = looks.load(SeqCst);
        for n in 6..60 {
            machines.machine("a").world().clock().sleep_by(t(n));
        }
        assert_eq!(looks.load(SeqCst), before);
        machines.resume("b");
        machines.machine("a").world().clock().sleep_by(t(60));
        over.store(1, SeqCst);
        join(pollers);
        assert!(looks.load(SeqCst) > before);
    });
}

/// A neighbour that changes something on every pass lets time go on only by force, which waits for
/// nobody who stands still.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_still_machine_does_not_hold_up_a_forced_move() {
    finished(1, |machines| {
        let over = Arc::new(AtomicU64::new(0));
        let sees = Arc::clone(&over);
        let busy = on(machines, "a", move |w| {
            let looks = SimAtomic::<u64>::default();
            while sees.load(SeqCst) == 0 {
                looks.fetch_add(1, SeqCst);
                w.threads().spin_hint();
            }
        });
        let still = on(machines, "b", |w| (0..300).for_each(|_| w.threads().spin_hint()));
        machines.pause("b", Some(ms(3)));
        let sleeps = on(machines, "a", move |w| {
            w.clock().sleep_by(t(2));
            over.store(1, SeqCst);
        });
        join([busy, still, sleeps]);
    });
}

#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_thread_that_pauses_its_own_machine_stands_still_at_once() {
    for seed in 1..=20 {
        let machines = Arc::new(built(two()));
        let (names, driven) = (machines.names().to_vec(), Arc::clone(&machines));
        let ran = run_one(&RunSettings::seeded(seed), &names, move || {
            driven.attach();
            let own = Arc::clone(&driven);
            let pauses = on(&driven, "b", move |w| {
                w.clock().sleep_by(t(1));
                own.pause("b", Some(ms(7)));
                assert_eq!(now(w), t(8));
            });
            let beside = on(&driven, "b", |w| {
                w.clock().sleep_by(t(2));
                assert_eq!(now(w), t(8));
            });
            join([pauses, beside]);
        });
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    }
}

#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_second_pause_lasts_to_the_later_end_and_a_resume_ends_any() {
    // The second pause, its resume, and when the machine goes on.
    let cases = [(Some(ms(2)), None, 25), (Some(ms(40)), None, 46), (None, Some(70), 70), (Some(ms(40)), Some(30), 30)];
    for (second, resumed, goes_on) in cases {
        finished(1, move |machines| {
            let sleeps = on(machines, "b", move |w| {
                w.clock().sleep_by(t(7));
                assert_eq!(now(w), t(goes_on), "{second:?}, resumed {resumed:?}");
            });
            pause_at_5(machines, Some(ms(20)));
            machines.machine("a").world().clock().sleep_by(t(6));
            machines.pause("b", second);
            if let Some(resumed) = resumed {
                machines.machine("a").world().clock().sleep_by(t(resumed));
                machines.resume("b");
            }
            join([sleeps]);
        });
    }
}

/// The steps of a clock reader grow with the time it has waited, and a pause is no waiting: after it
/// the loop still sees its instant within a step of what it had waited itself.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_clock_readers_steps_start_again_after_a_pause() {
    finished(1, |machines| {
        let reads = on(machines, "b", |w| {
            while w.clock().now() < t(805) {
                w.threads().spin_hint();
            }
            let seen = now(w);
            assert!(seen < t(807), "seen at {seen}");
        });
        pause_at_5(machines, Some(ms(795)));
        join([reads]);
    });
}

/// A program started on a still machine begins when that goes on; one that is killed there is gone at
/// once.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn programs_of_a_still_machine_start_late_and_die_at_once() {
    finished(1, |machines| {
        let sleeps = |w: SimWorld| {
            w.clock().sleep_by(Timestamp::MAX);
        };
        let killed = machines.start("b", "killed", sleeps);
        pause_at_5(machines, Some(ms(45)));
        let starts = |w: SimWorld| {
            assert_eq!(now(&w), t(50));
        };
        let late = machines.start("b", "late", starts);
        machines.machine("a").world().clock().sleep_by(t(6));
        killed.kill();
        assert!(matches!(killed.wait(), ChildOutcome::Signalled(_)));
        assert_eq!(now(machines.machine("a").world()), t(6));
        assert!(matches!(late.wait(), ChildOutcome::Exited(_)));
    });
}

/// The end of a pause is the end of its life's too: the next life runs, and a machine that is down
/// cannot be made to stand still.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_pause_ends_with_the_power() {
    finished(1, |machines| {
        pause_at_5(machines, None);
        machines.power_off("b", PowerOff::default());
        machines.pause("b", None);
        machines.boot("b");
        let runs = |w: SimWorld| {
            w.clock().sleep_by(t(1));
        };
        assert!(matches!(machines.start("b", "runs", runs).wait(), ChildOutcome::Exited(_)));
        assert_eq!(now(machines.machine("a").world()), t(6));
    });
}

/// Two machines wait for each other across a cut. A pause with an end is an event to come, and is
/// waited for; one without is named in the report.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_run_is_stuck_when_nothing_lets_a_still_machine_go_on() {
    let waits = |machines: &SimCluster, machine: &str, own: u8| {
        on(machines, machine, move |w| {
            let socket = w.net().udp_bind(at(own, 7000), &[]).expect("bound");
            let _ = w.net().poll_by(&socket, Interest::READABLE, Timestamp::MAX);
        })
    };
    let stuck = |lasts: Option<Duration>| {
        let ran = over(1, move |machines| {
            machines.links().cut("a.eth0", "b.eth0").expect("a cable");
            let both = [waits(machines, "a", 1), waits(machines, "b", 2)];
            pause_at_5(machines, lasts);
            join(both);
        });
        let RunEnded::Stopped { kind: Stopped::Deadlock, report, .. } = ran.end else {
            panic!("no deadlock: {:?}", ran.end)
        };
        report
    };
    let ended: String = stuck(Some(ms(10)));
    assert!(ended.contains("machine `b`, at 15ms of its clock\n"), "{ended}");
    let forever = stuck(None);
    assert!(forever.contains("machine `b`, at 5ms of its clock, standing still since 5ms, nothing lets it go on\n"), "{forever}");
}

/// Pauses at every instant, of either machine, among threads that wait, poll and send: the run ends,
/// and each seed goes one way.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_run_with_pauses_replays() {
    let run = |seed: u64| {
        let ran = finished(seed, move |machines| {
            let pair = [("a", 1, 2), ("b", 2, 1)].map(|(machine, own, other)| {
                on(machines, machine, move |w| {
                    let socket = w.net().udp_bind(at(own, 7000), &[]).expect("bound");
                    let mut buf = [0; 8];
                    for n in 1..=10 {
                        w.net().send_to(&socket, &[own], at(other, 7000)).expect("sent");
                        let by = Timestamp::ZERO + Duration::from_micros(400 * n);
                        if n % 2 == 0 {
                            w.clock().sleep_by(by);
                        } else {
                            w.net().poll_by(&socket, Interest::READABLE, by).expect("a wait");
                        }
                        while w.net().recv_from(&socket, &mut buf).expect("a look").is_some() {}
                        (0..50).for_each(|_| w.threads().spin_hint());
                    }
                })
            });
            for n in 1..=8_u64 {
                machines.machine("a").world().clock().sleep_by(Timestamp::ZERO + Duration::from_micros(311 * n + seed * 7));
                let one = if (n + seed).is_multiple_of(2) { "a" } else { "b" };
                machines.pause(one, Some(Duration::from_micros(97 * (n % 4) * seed)));
            }
            join(pair);
        });
        ran.schedule
    };
    for seed in 1..=40 {
        assert!(run(seed) == run(seed), "seed {seed} went another way the second time");
    }
}
