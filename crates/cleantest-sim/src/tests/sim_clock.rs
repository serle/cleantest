//! The simulated clock: it moves only when advanced, and a waiter wakes at its deadline.

use core::time::Duration;
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

use worldports::{Clock, Timestamp};

use crate::SimClock;

#[test]
fn time_moves_only_when_advanced() {
    let c = SimClock::at_zero();
    assert_eq!(c.now(), Timestamp::ZERO);
    c.advance(Duration::from_millis(5));
    assert_eq!(c.now(), Timestamp::from_nanos(5_000_000));
    let clone = c.clone();
    assert!(clone.same(&c));
    clone.advance_to(Timestamp::from_nanos(9_000_000));
    assert_eq!(c.now(), Timestamp::from_nanos(9_000_000));
}

#[test]
fn a_worker_wakes_at_its_deadline_and_not_before() {
    let c = SimClock::at("2026-12-04T16:00:00Z");
    let start = c.now();
    let deadline = start.checked_add(Duration::from_secs(1)).unwrap();
    let woke = Arc::new(AtomicBool::new(false));
    let (wc, w) = (c.clone(), Arc::clone(&woke));
    let h = c.spawn(move || {
        wc.sleep_by(deadline);
        w.store(true, Ordering::SeqCst);
        wc.now()
    });
    c.advance(Duration::from_millis(999));
    assert!(!woke.load(Ordering::SeqCst));
    c.advance(Duration::from_millis(1));
    assert_eq!(h.join(), deadline);
    assert!(woke.load(Ordering::SeqCst));
}
