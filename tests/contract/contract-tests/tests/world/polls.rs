//! Programs that only poll, each call answering at once: a thread that finds nothing yet lets
//! time reach what it looks for, with a spin hint between its looks and without one.

use std::{
    path::Path,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    thread,
    time::Duration,
};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use toycard::Toy;
use worldports::{Command, Completion as _, Event, EventfdFlags, ExitStatus, Interest, PollEntry, RingConfig, RingOf, RingOp, Stdio, Token, prelude::*};

use super::cards::cards;
use crate::support::{expect, world_from};

const SEEDS: u64 = 100;

/// Runs `body` under every seed, eight at a time, in a world of `yaml`: each run ends by itself.
fn every_seed(yaml: &'static str, name: &str, body: impl Fn(SimWorld) + Clone + Send + Sync + 'static) {
    let part = |from: u64| {
        for seed in (from..=SEEDS).step_by(8) {
            let w = world_from(yaml, &format!("{name}-{seed}")).expect("world");
            let ran = w.run_scheduled(&RunSettings::seeded(seed), body.clone());
            assert!(matches!(ran.end, RunEnded::Finished), "seed {seed}: {:?}", ran.end);
        }
    };
    thread::scope(|all| {
        for from in 1..=8 {
            all.spawn(move || part(from));
        }
    });
}

/// What a program does between two looks.
#[derive(Clone, Copy)]
enum Between {
    Hint,
    Nothing,
    /// It reads the clock, as a loop with a deadline of its own does.
    Clock,
}

const EVERY: [Between; 3] = [Between::Hint, Between::Nothing, Between::Clock];

impl Between {
    fn looks(self, w: &SimWorld) {
        match self {
            Self::Hint => w.threads().spin_hint(),
            Self::Nothing => {}
            Self::Clock => {
                let _ = w.clock().now();
            }
        }
    }
}

/// Looks until `look` answers.
fn poll<T>(w: &SimWorld, between: Between, mut look: impl FnMut() -> Option<T>) -> T {
    loop {
        if let Some(found) = look() {
            return found;
        }
        between.looks(w);
    }
}

fn small() -> RingConfig {
    RingConfig {
        entries: 8,
        recv_slots: 0,
        send_slots: 0,
        slot_len: 0,
        files: 1,
        ..RingConfig::default()
    }
}

fn push(w: &SimWorld, ring: &mut RingOf<SimWorld>, op: RingOp<'_>) {
    w.os().ring_push(ring, op).map_err(|e| e.error).expect("push");
    w.os().ring_submit(ring).expect("submit");
}

fn next(w: &SimWorld, ring: &mut RingOf<SimWorld>) -> Option<(u64, bool)> {
    w.os().ring_next(ring).expect("ring_next").map(|c| (c.token().0, c.result().is_ok()))
}

/// Submit and poll: the completion comes at its own instant, within the latency its kind has.
///
/// Doors: `os.ring_next`.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_polled_ring_gets_its_completion() {
    for between in EVERY {
        every_seed("{}", "polls-nop", move |w| {
            let mut ring = w.os().ring_setup(small()).expect("ring");
            // Not the read the scheduler counts: after that one, polling alone holds time a while.
            let start = w.clock().now_unobserved();
            push(&w, &mut ring, RingOp::nop(Token(1)));
            expect(&poll(&w, between, || next(&w, &mut ring))).eq((1, true));
            let took = w.clock().now_unobserved().saturating_since(start);
            assert!(took < Duration::from_millis(1), "a no-op took {took:?}");
        });
    }
}

/// A timeout's completion comes no earlier than its deadline; an instant that passed holds
/// nothing of the next operation's.
///
/// Doors: `os.ring_next`.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_polled_ring_gets_a_timeout_at_its_deadline() {
    for between in EVERY {
        every_seed("{}", "polls-timeout", move |w| {
            let mut ring = w.os().ring_setup(small()).expect("ring");
            for token in 1..=3 {
                let by = w.clock().now() + Duration::from_millis(1);
                push(&w, &mut ring, RingOp::timeout(by, Token(token)));
                expect(&poll(&w, between, || next(&w, &mut ring)).0).eq(token);
                let late = w.clock().now();
                assert!(late >= by && late < by + Duration::from_millis(1), "due at {by}, reaped at {late}");
            }
        });
    }
}

/// Two rings polled in turn: neither's instant hides the other's.
///
/// Doors: `os.ring_next`.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn two_rings_polled_in_turn_each_complete() {
    every_seed("{}", "polls-two-rings", |w| {
        let mut rings = [1, 2].map(|_| w.os().ring_setup(small()).expect("ring"));
        let start = w.clock().now();
        for (i, ring) in rings.iter_mut().enumerate() {
            let by = start + Duration::from_micros([2000, 50][i]);
            push(&w, ring, RingOp::timeout(by, Token(i as u64)));
        }
        let mut order = Vec::new();
        while order.len() < 2 {
            for ring in &mut rings {
                order.extend(next(&w, ring).map(|(token, _)| token));
            }
            w.threads().spin_hint();
        }
        expect(&order).eq(vec![1, 0]);
    });
}

/// A ring dropped with an operation out leaves no instant behind: a lone poll of nothing ends as
/// the livelock it is, and time stays where it was.
///
/// Doors: `os.ring_setup`.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_dropped_ring_leaves_no_event() {
    let w = world_from("{}", "polls-dropped").expect("world");
    let ran = w.run_scheduled(&RunSettings::seeded(1), |w| {
        let mut ring = w.os().ring_setup(small()).expect("ring");
        push(&w, &mut ring, RingOp::timeout(w.clock().now() + Duration::from_secs(3), Token(1)));
        drop(ring);
        loop {
            w.threads().spin_hint();
        }
    });
    assert!(format!("{:?}", ran.end).contains("Livelock"), "{:?}", ran.end);
    assert!(ran.elapsed < Duration::from_secs(1), "time went to a dropped ring's instant: {:?}", ran.elapsed);
}

/// A thread that polls its ring lets the thread it waits for run: its wake ends the wait in the
/// ring.
///
/// Doors: `os.ring_next`, `os.futex_wake`.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_polled_ring_sees_another_threads_wake() {
    for between in EVERY {
        every_seed("{}", "polls-wake", move |w| {
            let word = Arc::new(AtomicU32::new(0));
            let (theirs, other) = (Arc::clone(&word), w.clone());
            let mut waker = w
                .threads()
                .spawn("waker", move || {
                    other.clock().sleep_by(other.clock().now() + Duration::from_micros(300));
                    theirs.store(1, Ordering::Release);
                    other.os().futex_wake(&theirs, 1);
                })
                .expect("a thread");
            let mut ring = w.os().ring_setup(small()).expect("ring");
            push(&w, &mut ring, RingOp::futex_wait(&word, 0, Token(1)));
            expect(&poll(&w, between, || next(&w, &mut ring)).0).eq(1);
            let by = w.clock().now() + Duration::from_secs(1);
            w.threads().join_by(&mut waker, by).expect("join").expect("ended").expect("no panic");
        });
    }
}

/// A close tried again and again, and a look at a poller that watches the ring.
///
/// Doors: `os.ring_close`, `os.poller_wait`, `os.poll`.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_ring_is_polled_through_its_close_and_its_descriptor() {
    for between in EVERY {
        every_seed("host: { kernel: { io_uring: { exec: 0us, latency: { nop: 5us } } } }", "polls-close", move |w| {
            let os = w.os();
            let mut ring = os.ring_setup(small()).expect("ring");
            let poller = os.poller_create().expect("poller");
            os.poller_add(&poller, &ring, Interest::READABLE, Token(9)).expect("watched");
            push(&w, &mut ring, RingOp::nop(Token(1)));
            let mut events = [Event::default(); 2];
            poll(&w, between, || os.poller_wait(&poller, &mut events).expect("a look").map(|_| ()));
            expect(&next(&w, &mut ring)).eq(Some((1, true)));
            push(&w, &mut ring, RingOp::nop(Token(2)));
            poll(&w, between, || os.poll(&mut [PollEntry::new(&ring, Interest::READABLE)]).expect("a look"));
            push(&w, &mut ring, RingOp::nop(Token(3)));
            let mut open = Some(ring);
            poll(&w, between, || match os.ring_close(open.take()?) {
                Ok(()) => Some(()),
                Err(back) => {
                    open = Some(back.value);
                    None
                }
            });
        });
    }
}

/// An event counter another thread adds to.
///
/// Doors: `os.eventfd_read`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_polled_counter_is_seen() {
    for between in EVERY {
        every_seed("{}", "polls-eventfd", move |w| {
            let fd = Arc::new(w.os().eventfd(0, EventfdFlags::empty()).expect("eventfd"));
            let (theirs, other) = (Arc::clone(&fd), w.clone());
            let mut adder = w
                .threads()
                .spawn("adder", move || {
                    other.clock().sleep_by(other.clock().now() + Duration::from_millis(2));
                    other.os().eventfd_write(&*theirs, 3).expect("added").expect("room");
                })
                .expect("a thread");
            let n = poll(&w, between, || w.os().eventfd_read(&*fd).expect("a read"));
            expect(&n.get()).eq(3);
            let by = w.clock().now() + Duration::from_secs(1);
            w.threads().join_by(&mut adder, by).expect("join").expect("ended").expect("no panic");
        });
    }
}

/// A declared program's output and end come while its parent only polls for them.
///
/// Doors: `processes.read`, `processes.wait`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_polled_child_prints_and_ends() {
    const YAML: &str = r#"host: { commands: { spx-snapshot: [ { after: 20ms, stdout: "6050.25\n" } ] } }"#;
    for between in EVERY {
        every_seed(YAML, "polls-child", move |w| {
            let p = w.processes();
            let start = w.clock().now();
            let cmd = Command {
                stdout: Stdio::Pipe,
                ..Command::new("spx-snapshot")
            };
            let (child, pipes) = p.spawn(&cmd, &[]).expect("spawned");
            let out = pipes.stdout.expect("piped");
            let mut buf = [0; 32];
            let n = poll(&w, between, || p.read(&out, &mut buf).expect("a read"));
            expect(&&buf[..n]).eq(b"6050.25\n");
            expect(&w.clock().now().saturating_since(start)).eq(Duration::from_millis(20));
            expect(&poll(&w, between, || p.wait(&child).expect("a look"))).eq(ExitStatus::Exited(0));
        });
    }
}

/// A timeline point another thread signals.
///
/// Doors: `os.syncobj_wait`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_polled_syncobj_is_seen_signalled() {
    for between in EVERY {
        every_seed("host: { devices: [ { gpu: { model: L4, render_node: renderD128 } } ] }", "polls-syncobj", move |w| {
            let obj = Arc::new(w.os().syncobj_create(Path::new("/dev/dri/renderD128"), false).expect("a syncobj"));
            let (theirs, other) = (Arc::clone(&obj), w.clone());
            let mut signaller = w
                .threads()
                .spawn("signaller", move || {
                    other.clock().sleep_by(other.clock().now() + Duration::from_millis(2));
                    other.os().syncobj_signal(&theirs, 1).expect("signalled");
                })
                .expect("a thread");
            poll(&w, between, || w.os().syncobj_wait(&obj, 1).expect("a look").then_some(()));
            let by = w.clock().now() + Duration::from_secs(1);
            w.threads().join_by(&mut signaller, by).expect("join").expect("ended").expect("no panic");
        });
    }
}

/// A card's completion queue polled through its library, whose empty poll says so.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_polled_card_completes() {
    for between in EVERY {
        for seed in 1..=SEEDS {
            let ran = cards("", &format!("polls-card-{seed}")).run_scheduled(&RunSettings::seeded(seed), move |w| {
                let toy = Toy::load(&w);
                let (dev, far) = (toy.open(c"toy0").expect("toy0"), toy.open(c"toy1").expect("toy1"));
                let _ = toy.queue(dev, 1);
                toy.connect(dev, 1, far);
                toy.post(dev, 1, &[4800]);
                expect(&poll(&w, between, || toy.poll(dev, 1))).eq((4800, 0));
            });
            assert!(matches!(ran.end, RunEnded::Finished), "seed {seed}: {:?}", ran.end);
        }
    }
}

/// Looking for a run that hangs costs a run that does not next to nothing: what watches it waits
/// for its end, and not for the next look.
#[test]
#[cfg_attr(miri, ignore = "real time")]
fn a_short_run_is_over_when_its_program_is() {
    let began = std::time::Instant::now();
    for seed in 1..=100 {
        let ran = world_from("{}", &format!("short-{seed}"))
            .expect("world")
            .run_scheduled(&RunSettings::seeded(seed), |w| w.clock().sleep_by(w.clock().now() + Duration::from_millis(1)));
        assert_eq!(ran.end, RunEnded::Finished);
    }
    let took = began.elapsed();
    assert!(took < Duration::from_secs(1), "100 short runs took {took:?}, as long as 100 looks");
}
