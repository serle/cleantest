//! `SystemClock`'s timer heap stays bounded: a sleep registers once however often it is polled,
//! and a sleep dropped before its deadline leaves the heap.
//!
//! Each test reads the process's resident size, so each runs isolated: a sibling test's
//! allocations would count as the heap's growth.
use core::{
    pin::pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
use std::{fs, time::Instant};

use cleantest::{expect, isolated_test};
use worldports::Clock;
use worldports_host::SystemClock;

fn rss_kib() -> u64 {
    let s = fs::read_to_string("/proc/self/status").unwrap_or_default();
    s.lines()
        .find(|l| l.starts_with("VmRSS:"))
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|n| n.parse().ok())
        .unwrap_or(0)
}

#[isolated_test]
#[cfg_attr(miri, ignore = "two million polls")]
fn polling_a_long_sleep_does_not_grow_the_heap() {
    let c = SystemClock;
    let mut sleep = pin!(c.sleep_by_async(c.now() + Duration::from_secs(3600)));
    let mut cx = Context::from_waker(Waker::noop());
    let _ = sleep.as_mut().poll(&mut cx);
    let before = rss_kib();
    let t0 = Instant::now();
    let n = 2_000_000u32;
    for _ in 0..n {
        assert!(matches!(sleep.as_mut().poll(&mut cx), Poll::Pending));
    }
    let took = t0.elapsed();
    let grew = rss_kib().saturating_sub(before);
    println!("polls: {n}; RSS +{grew} KiB; {:.0} ns per poll", took.as_nanos() as f64 / f64::from(n));
    expect(&grew).le(8192);
}

#[isolated_test]
#[cfg_attr(miri, ignore = "a million sleeps")]
fn dropped_sleeps_leave_the_heap() {
    let c = SystemClock;
    let mut cx = Context::from_waker(Waker::noop());
    {
        let mut s = pin!(c.sleep_by_async(c.now() + Duration::from_secs(3600)));
        let _ = s.as_mut().poll(&mut cx);
    }
    let before = rss_kib();
    let n = 1_000_000u32;
    for _ in 0..n {
        let mut s = pin!(c.sleep_by_async(c.now() + Duration::from_secs(3600)));
        let _ = s.as_mut().poll(&mut cx);
    }
    let grew = rss_kib().saturating_sub(before);
    println!("{n} one-hour sleeps polled once and dropped: RSS +{grew} KiB");
    expect(&grew).le(8192);
}

#[test]
fn a_short_sleep_still_fires() {
    let c = SystemClock;
    let start = Instant::now();
    pollster::block_on(c.sleep_by_async(c.now() + Duration::from_millis(20)));
    expect(&(start.elapsed() >= Duration::from_millis(20))).eq(true);
}
