//! The clocks through the surface: the simulated clock a test drives, the system clock and
//! tokio's, and `Timestamp`'s text.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU32, Ordering},
    },
    time::Duration,
};

use cleantest_contract::SimClock;
use tokio::runtime::Builder;
use worldports::{Clock, Os as _, Timestamp, WallClockId, WallTime, World as _};
use worldports_host::{Host, ProcessClock, SystemClock, TokioClock};

fn at(s: &str) -> WallTime {
    WallTime::parse_rfc3339(s).expect("RFC 3339")
}

#[test]
fn a_timestamp_reads_and_writes_rfc3339() {
    let t = at("2026-12-04T09:30:00.25-05:00");
    assert_eq!(t.to_string(), "2026-12-04T14:30:00.250000000Z");
    assert_eq!(at("1970-01-01T00:00:00Z"), WallTime::EPOCH);
    assert!(WallTime::parse_rfc3339("2026-12-04").is_err());
    let s = Timestamp::ZERO;
    assert_eq!(s.checked_add(Duration::from_millis(750)).map(|u| u.saturating_since(s)), Some(Duration::from_millis(750)));
}

#[test]
fn the_sim_clock_wakes_each_worker_at_its_own_deadline_in_order() {
    let c = SimClock::at("2026-12-04T16:00:00Z");
    let t0 = c.now();
    let order = Arc::new(AtomicU32::new(0));
    let workers: Vec<_> = [300u64, 100, 200]
        .into_iter()
        .map(|ms| {
            let (wc, o) = (c.clone(), Arc::clone(&order));
            let due = t0.checked_add(Duration::from_millis(ms)).expect("in range");
            c.spawn(move || {
                wc.sleep_by(due);
                (ms, wc.now(), o.fetch_add(1, Ordering::SeqCst))
            })
        })
        .collect();
    c.advance(Duration::from_millis(300));
    let mut done: Vec<_> = workers.into_iter().map(|h| h.join()).collect();
    done.sort_by_key(|d| d.2);
    let woke: Vec<_> = done.iter().map(|d| (d.0, d.1.saturating_since(t0))).collect();
    assert_eq!(woke, [(100, Duration::from_millis(100)), (200, Duration::from_millis(200)), (300, Duration::from_millis(300))]);
}

#[test]
fn the_sim_clock_lists_its_pending_deadlines() {
    let c = SimClock::at_zero();
    let due = Timestamp::from_nanos(5_000);
    let wc = c.clone();
    let h = c.spawn(move || wc.sleep_by(due));
    // The worker parks on the clock before `advance` moves it.
    c.advance(Duration::from_nanos(1));
    assert_eq!(c.pending(), [due]);
    c.advance_to(due);
    h.join();
    assert!(c.pending().is_empty());
}

#[test]
fn the_system_clock_is_wall_time_and_waits_until_its_deadline() {
    let c = SystemClock::process();
    let t = c.now();
    let wall = Host.os().clock_gettime(WallClockId::Realtime);
    assert!(wall > at("2026-01-01T00:00:00Z"), "{wall}");
    let due = t.checked_add(Duration::from_millis(20)).expect("in range");
    c.sleep_by(due);
    assert!(c.now() >= due);
}

#[tokio::test(start_paused = true)]
async fn tokio_s_clock_follows_paused_time() {
    let c = TokioClock::new();
    let t0 = c.now();
    c.sleep_by_async(t0.checked_add(Duration::from_secs(90)).expect("in range")).await;
    assert_eq!(c.now().saturating_since(t0), Duration::from_secs(90));
}

/// The clock's doors on the system's clock and a test's: a deadline already passed returns at
/// once from both waits, two readings of the kernel's clock are as far apart as they say, and a
/// spawned thread's value comes back through its join.
fn clock_answers<C: Clock>(c: &C, seven: impl FnOnce() -> u32) -> Vec<String> {
    let t = c.now();
    c.sleep_by(t);
    let rt = Builder::new_current_thread().build().expect("a runtime");
    rt.block_on(c.sleep_by_async(t));
    let far = 1 << 60;
    let apart = c.at_monotonic(far + 250).zip(c.at_monotonic(far)).map(|(b, a)| b.saturating_since(a));
    vec![format!("not before {}", c.now() >= t), format!("apart {apart:?}"), format!("joined {}", seven())]
}

/// Doors: `clock.now`, `clock.sleep_by`, `clock.sleep_by_async`, `clock.at_monotonic`.
#[test]
#[cfg_attr(miri, ignore = "a runtime and real threads")]
fn the_clock_doors_answer_alike_on_the_system_and_a_test_clock() {
    let sim = SimClock::at("2026-12-04T16:00:00Z");
    let host = clock_answers(SystemClock::process(), || std::thread::spawn(|| 7).join().expect("joined"));
    assert!(host.iter().any(|line| line == "apart Some(250ns)"), "{host:?}");
    assert_eq!(host, clock_answers(&sim, || sim.spawn(|| 7).join()));
}
