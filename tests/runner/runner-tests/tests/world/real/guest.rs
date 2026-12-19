//! The library's own thread calls the program, which wakes a thread of the test's world.

use core::{num::NonZeroUsize, sync::atomic::Ordering, time::Duration};
use std::sync::Arc;

use cleantest::{RealClockScenario, RealClockWorld, prelude::*};
use tickcard::{Stamped, TickCard};
use worldports::{Timestamp, prelude::*};

use super::{Guest, over_guest};

type U32 = <<RealClockWorld as World>::Threads as Threads>::Atomic<u32>;

/// Each of the ways a guest ends a wait: a futex wake, an unpark, a notify under a mutex, and a
/// store a thread polls for. Two other threads keep the token busy meanwhile.
fn wakes(s: RealClockScenario) {
    let w = s.world();
    let guest = Guest::open(&w);
    let word = Arc::new(U32::new(0));
    let busy: Vec<_> = (0..2)
        .map(|_| {
            let mine = w.clone();
            w.threads()
                .spawn("busy", move || {
                    for _ in 0..20 {
                        mine.threads().yield_now();
                        guest.step(&mine, || mine.threads().yield_now());
                    }
                })
                .expect("a thread")
        })
        .collect();

    let (theirs, set) = (w.clone(), Arc::clone(&word));
    guest.later(&w, 0, move || {
        set.store(1, Ordering::Release);
        theirs.os().futex_wake(set.as_std(), 1);
    });
    while word.load(Ordering::Acquire) == 0 {
        w.os().futex_wait_by(word.as_std(), 0, Timestamp::MAX);
    }

    let (theirs, me) = (w.clone(), w.threads().current());
    guest.later(&w, 100_000, move || theirs.threads().unpark(&me));
    assert!(w.threads().park_by(Timestamp::MAX).is_some());

    let set = Arc::clone(&word);
    guest.later(&w, 0, move || set.store(2, Ordering::Release));
    while word.load(Ordering::Acquire) != 2 {
        w.threads().spin_hint();
    }
    for mut thread in busy {
        assert!(w.threads().join_by(&mut thread, Timestamp::MAX).expect("joined").expect("ended").is_ok());
    }

    // With nobody else inside the library, which the guest holds the lock of while it waits
    // for the world's (`a_circle_through_the_librarys_own_lock_..` in door.rs is the other case).
    let shared = Arc::new((w.threads().mutex(0_u32), w.threads().condvar()));
    let (theirs, told) = (w.clone(), Arc::clone(&shared));
    guest.later(&w, 0, move || {
        *theirs.threads().lock_by(&told.0, Timestamp::MAX).expect("the lock") += 1;
        theirs.threads().condvar_notify_one(&told.1);
    });
    let mut held = w.threads().lock_by(&shared.0, Timestamp::MAX).expect("the lock");
    while *held == 0 {
        held = w.threads().condvar_wait_by(&shared.1, held, Timestamp::MAX).expect("a notify, and no deadline");
    }
    drop(held);
    // SAFETY: the function takes nothing and reads a flag.
    expect(&unsafe { (guest.crowded)() }).eq(0);
}

#[test]
fn a_callback_on_the_librarys_own_thread_wakes_a_world_thread() {
    Scenario::from_yaml(&over_guest("seeds: 100", "")).on_clock::<RealClock>().each_seed(wakes);
}

/// A guest waits for the program, for real, and stops nobody: a barrier it shares with a world
/// thread, and a wait with a deadline nobody ends.
fn a_guest_waits(s: RealClockScenario) {
    let w = s.world();
    let guest = Guest::open(&w);
    let meet = Arc::new(w.threads().barrier(NonZeroUsize::new(2).expect("not zero")));
    let late = Arc::new(U32::new(0));
    let (theirs, met, timed) = (w.clone(), Arc::clone(&meet), Arc::clone(&late));
    guest.later(&w, 0, move || {
        let until = theirs.clock().now() + Duration::from_millis(1);
        assert!(theirs.threads().park_by(until).is_none());
        timed.store(u32::from(theirs.clock().now() >= until), Ordering::Release);
        theirs.threads().barrier_wait_by(&met, Timestamp::MAX);
    });
    assert!(w.threads().barrier_wait_by(&meet, Timestamp::MAX).is_some());
    // Its deadline came, and not before its time.
    expect(&late.load(Ordering::Acquire)).eq(1);
}

#[test]
fn a_guest_waits_for_real_and_stops_nobody() {
    Scenario::from_yaml(&over_guest("seeds: 50", "")).on_clock::<RealClock>().each_seed(a_guest_waits);
}

const CARD: &str = r"
  , host: { devices: [ { nic: { name: ticks0, driver: tickcard, latency: [1us, 50us] } } ] }
  , faults: { ticks0.quote: { nth: 2, lost: true } }";

/// The toy card's scenario, with a guest that posts to the card while world threads poll it.
fn a_card_beside_a_guest(s: RealClockScenario) {
    let w = s.world();
    let guest = Guest::open(&w);
    let (_, card) = w.cards::<TickCard>().into_iter().next().expect("the declared card");
    let theirs = w.clone();
    guest.later(&w, 0, move || {
        for price in [5900, 5905, 5910, 5915] {
            theirs.on_card(card, |c, out| c.post(price, out));
            theirs.threads().yield_now();
        }
    });
    let mut back = Vec::new();
    while back.len() < 4 {
        w.clock().sleep_by(w.clock().now() + Duration::from_micros(5));
        guest.step(&w, || back.extend(w.on_card(card, |c, _| c.take())));
    }
    let mut prices: Vec<u64> = back.into_iter().map(|q| if let Stamped::Price(price) = q { price } else { 0 }).collect();
    prices.sort_unstable();
    expect(&prices).eq(vec![0, 5900, 5910, 5915]);
}

#[test]
fn a_toy_card_is_stepped_beside_a_guest() {
    Scenario::from_yaml(&over_guest("seeds: 100", CARD)).on_clock::<RealClock>().each_seed(a_card_beside_a_guest);
}
