//! What an event loop asks of a simulated ring: a wait on a word through it, woken by a thread or
//! by a ring, and a close that never waits. And a leak the program reports, which the world keeps
//! until a test takes it.

use std::{
    io,
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use worldports::{Completion as _, RingConfig, RingOf, RingOp, Token, prelude::*};

use crate::support::{caught, expect, world_from};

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
}

fn done(w: &SimWorld, ring: &mut RingOf<SimWorld>) -> Vec<(u64, Result<usize, Option<i32>>)> {
    let mut out = Vec::new();
    while let Some(c) = w.os().ring_next(ring).expect("ring_next") {
        out.push((c.token().0, c.result().map_err(|e| e.raw_os_error())));
    }
    out
}

/// On every seed a thread parked in the ring's enter is woken by another thread's store and wake,
/// whichever of the push and the store comes first: no wake is lost.
///
/// Doors: `os.ring_enter_by`, `os.futex_wake`.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_wake_by_a_thread_ends_a_rings_wait() {
    let (mut woken, mut changed) = (0, 0);
    for seed in 1..=64 {
        let w = world_from("{}", &format!("ring-futex-{seed}")).expect("world");
        let (woke, saw) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
        let (woke2, saw2) = (Arc::clone(&woke), Arc::clone(&saw));
        let ran = w.run_scheduled(&RunSettings::seeded(seed), move |w| {
            let word = Arc::new(AtomicU32::new(0));
            let (theirs, other) = (Arc::clone(&word), w.clone());
            let mut waker = w
                .threads()
                .spawn("waker", move || {
                    theirs.store(1, Ordering::Release);
                    other.os().futex_wake(&theirs, 1)
                })
                .expect("a thread");
            let mut ring = w.os().ring_setup(small()).expect("ring");
            push(&w, &mut ring, RingOp::futex_wait(&word, 0, Token(1)));
            let by = w.clock().now() + Duration::from_secs(1);
            w.os().ring_enter_by(&mut ring, 1, by).expect("enter").expect("the wait ended before its deadline");
            let seen = done(&w, &mut ring);
            assert!(seen == [(1, Ok(0))] || seen == [(1, Err(Some(libc::EAGAIN)))], "seed {seed}: {seen:?}");
            let count = w.threads().join_by(&mut waker, by).expect("join").expect("ended").expect("no panic");
            woke2.store(count, Ordering::Relaxed);
            saw2.store(u32::from(seen[0].1.is_ok()), Ordering::Relaxed);
        });
        assert!(matches!(ran.end, RunEnded::Finished), "seed {seed}: {:?}", ran.end);
        assert_eq!(woke.load(Ordering::Relaxed), saw.load(Ordering::Relaxed), "seed {seed}: the wake counts the wait it ended");
        if saw.load(Ordering::Relaxed) == 1 { woken += 1 } else { changed += 1 }
    }
    assert!(woken > 0 && changed > 0, "both orders are reached: {woken} woken, {changed} changed");
}

/// Off a scheduled run too, a ring's wake counts the thread it woke and then the rings.
///
/// Doors: `os.ring_submit`, `os.ring_next`.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_wake_by_a_ring_ends_another_rings_wait() {
    let w = SimWorld::new();
    let word = AtomicU32::new(5);
    let (mut waits, mut wakes) = (w.os().ring_setup(small()).expect("ring"), w.os().ring_setup(small()).expect("ring"));
    push(&w, &mut waits, RingOp::futex_wait(&word, 5, Token(1)));
    push(&w, &mut waits, RingOp::futex_wait(&word, 5, Token(2)));
    w.os().ring_submit(&mut waits).expect("submit");
    push(&w, &mut wakes, RingOp::futex_wake(&word, 1, Token(3)));
    w.os().ring_submit(&mut wakes).expect("submit");
    expect(&done(&w, &mut wakes)).eq(vec![(3, Ok(1))]);
    expect(&done(&w, &mut waits)).eq(vec![(1, Ok(0))]);
    push(&w, &mut waits, RingOp::cancel(Token(2), Token(4)));
    w.os().ring_submit(&mut waits).expect("submit");
    let mut cancelled = done(&w, &mut waits);
    cancelled.sort_unstable();
    expect(&cancelled).eq(vec![(2, Err(Some(libc::ECANCELED))), (4, Ok(0))]);
    expect(&w.os().futex_wake(&word, 9)).eq(0);
}

/// `ring_close` hands back a ring whose operation has run and not completed; `ring_close_by`
/// waits for it.
///
/// Doors: `os.ring_close`, `os.ring_close_by`.
#[test]
#[cfg_attr(miri, ignore = "real threads")]
fn a_ring_with_a_completion_to_come_is_handed_back() {
    let w = world_from("host: { kernel: { io_uring: { exec: 0us, latency: { nop: 5us } } } }", "ring-close").expect("world");
    let ran = w.run_scheduled(&RunSettings::seeded(1), |w| {
        let mut ring = w.os().ring_setup(small()).expect("ring");
        push(&w, &mut ring, RingOp::nop(Token(1)));
        w.os().ring_submit(&mut ring).expect("submit");
        let refused = w.os().ring_close(ring).expect_err("the no-op's completion is to come");
        assert_eq!(refused.error.kind(), io::ErrorKind::ResourceBusy);
        let by = w.clock().now() + Duration::from_millis(1);
        w.os().ring_close_by(refused.value, by).map_err(|e| e.error).expect("closed in time");
        assert!(w.clock().now() < by, "closed as the completion came");
    });
    assert!(matches!(ran.end, RunEnded::Finished), "{:?}", ran.end);
}

/// A leak the program reports fails the test at the world's end, and one a test took does not; the
/// report names the resource, the reason and the line.
///
/// Doors: `os.report_leak`.
#[test]
fn a_reported_leak_is_taken_or_fails_the_test() {
    let end = caught(|| {
        let w = SimWorld::new();
        w.os().report_leak("ibv_pd", format_args!("dropped with {} blocks registered", 2));
        drop(w);
    });
    expect(&end).contains_substring("leaked `ibv_pd`");
    expect(&end).contains_substring("dropped with 2 blocks registered");
    expect(&end).contains_substring("ring_waits.rs");

    let w = SimWorld::new();
    w.os().report_leak("ibv_cq", format_args!("its events were not acknowledged"));
    let leaks = w.take_leaks();
    expect(&leaks.iter().map(|l| (l.what(), l.why().to_owned())).collect::<Vec<_>>()).eq(vec![("ibv_cq", "its events were not acknowledged".to_owned())]);
    drop(w);
}
