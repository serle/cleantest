//! The clock across threads; it never judges whether a wait can end:
//! - a `Sim` task (or a step under `run_in`) awaiting work another thread finishes is waited for;
//! - a counted thread joining is parked, and the joined thread's exit makes it run again, so a
//!   supervisor joining its sleeping worker finishes, and a join chain nobody advances waits;
//! - only the thread that made the clock (or a step of the scenario whose clock it is) advances
//!   it; a helper's advance is refused, so the maker's wait on it waits;
//! - waits nothing ends: a wait on a thread that did not make the clock, and a counted worker
//!   idling on a channel (each ends by the test runner's timeout; here, by the watchdog).

use std::{
    pin::Pin,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, Ordering},
        mpsc,
    },
    task::{Context, Poll, Waker},
    thread,
    time::Duration,
};

use cleantest::{Sim, prelude::*, sut};
use cleantest_contract::Sink;
use worldports::{Timestamp, World, prelude::*};
use worldports_host::Host;

use crate::support::{
    NoConfig,
    hang::{Outcome, watch},
    payload_text,
};

/// Returns the instant `ms` milliseconds after the epoch.
fn at(ms: u64) -> Timestamp {
    Timestamp::from_nanos(ms * 1_000_000)
}

/// The test thread makes the clock and waits on it, and a helper thread tries to advance it
/// 100 ms later. Only the maker advances outside a step of the clock's scenario or a `Sim` (the
/// helper's advance is refused), so the maker's wait waits: never judged.
#[test]
#[cfg_attr(
    miri,
    ignore = "hangs by design (a wait the clock does not judge); the watchdog that ends it leaves its thread behind, which Miri refuses at exit"
)]
fn the_makers_wait_waits_when_no_other_thread_may_advance() {
    let o = watch(2000, || {
        let clock = SimClock::at_zero();
        let c2 = clock.clone();
        let h = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            c2.advance(Duration::from_secs(1));
        });
        clock.sleep_by(at(1000));
        h.join().expect("invariant: the helper's refused advance panics on its own thread, which joins");
        format!("woke at {}", clock.now())
    });
    assert_eq!(o, Outcome::Hung);
}

/// The same through `ClockJoin::join` of a worker parked until 1 s.
#[test]
#[cfg_attr(
    miri,
    ignore = "hangs by design (a wait the clock does not judge); the watchdog that ends it leaves its thread behind, which Miri refuses at exit"
)]
fn the_makers_join_waits_when_no_other_thread_may_advance() {
    let o = watch(2000, || {
        let clock = SimClock::at_zero();
        let (c1, c2) = (clock.clone(), clock.clone());
        let w = clock.spawn(move || c1.sleep_by(at(1000)));
        let h = thread::spawn(move || {
            thread::sleep(Duration::from_millis(100));
            c2.advance(Duration::from_secs(1));
        });
        w.join();
        h.join().expect("invariant: the helper's refused advance panics on its own thread, which joins");
        format!("joined at {}", clock.now())
    });
    assert_eq!(o, Outcome::Hung);
}

/// The clock is made on another thread (a fixture, a lazy static, a helper); the test
/// thread then waits on it with nothing that can ever advance it.
#[test]
#[cfg_attr(
    miri,
    ignore = "hangs by design (a wait the clock does not judge); the watchdog that ends it leaves its thread behind, which Miri refuses at exit"
)]
fn a_join_on_a_thread_that_did_not_make_the_clock_is_not_judged() {
    let o = watch(2000, || {
        let clock = thread::spawn(SimClock::at_zero).join().expect("invariant: making a clock does not panic");
        let c1 = clock.clone();
        let w = clock.spawn(move || c1.sleep_by(at(1000)));
        w.join();
        "joined".into()
    });
    assert_eq!(o, Outcome::Hung, "a wait on a thread that did not make the clock is never judged");
}

/// The same with `sleep_by` on the test thread.
#[test]
#[cfg_attr(
    miri,
    ignore = "hangs by design (a wait the clock does not judge); the watchdog that ends it leaves its thread behind, which Miri refuses at exit"
)]
fn a_wait_on_a_thread_that_did_not_make_the_clock_is_not_judged() {
    let o = watch(2000, || {
        let clock = thread::spawn(SimClock::at_zero).join().expect("invariant: making a clock does not panic");
        clock.sleep_by(at(1000));
        "woke".into()
    });
    assert_eq!(o, Outcome::Hung, "a wait on a thread that did not make the clock is never judged");
}

/// A supervisor thread, started through the clock, joins its own sub-worker, which sleeps on
/// the clock until 1 s. The joining supervisor counts as parked, so `advance(2s)` fires 1 s; the
/// sub-worker's exit counts the supervisor running again, and the advance waits for it to
/// finish.
#[test]
fn a_supervisor_joining_its_sleeping_worker_finishes_in_the_advance() {
    let o = watch(2000, || {
        let clock = SimClock::at_zero();
        let done = Arc::new(AtomicBool::new(false));
        let (c, d) = (clock.clone(), done.clone());
        let sup = clock.spawn(move || {
            let c2 = c.clone();
            let sub = c.spawn(move || c2.sleep_by(at(1000)));
            sub.join();
            d.store(true, Ordering::Release);
        });
        clock.advance(Duration::from_secs(2));
        sup.join();
        format!("supervisor done = {}", done.load(Ordering::Acquire))
    });
    assert_eq!(o, Outcome::Returned("supervisor done = true".into()));
}

/// A thread fed by a channel that sleeps on the clock between messages.
/// Started through the clock, it counts as running while it waits for the next message, which
/// the clock cannot see, so an `advance` that finds it idle waits until the test runner's
/// timeout. With `SystemClock` (production) the same code runs; a worker that idles on the
/// clock instead (a poll interval) does not hang.
#[test]
#[cfg_attr(
    miri,
    ignore = "hangs by design (a wait the clock does not judge); the watchdog that ends it leaves its thread behind, which Miri refuses at exit"
)]
fn a_counted_worker_idling_on_a_channel_hangs_the_advance() {
    let o = watch(2000, || {
        let clock = SimClock::at_zero();
        let (tx, rx) = mpsc::channel::<u32>();
        let n = Arc::new(AtomicU32::new(0));
        let (c, k) = (clock.clone(), n.clone());
        let _w = clock.spawn(move || {
            while let Ok(_m) = rx.recv() {
                c.sleep_by(c.now() + Duration::from_secs(1));
                k.fetch_add(1, Ordering::AcqRel);
            }
        });
        tx.send(1).expect("invariant: the worker holds the receiver");
        clock.advance(Duration::from_secs(1));
        format!("handled {}", n.load(Ordering::Acquire))
    });
    assert_eq!(o, Outcome::Hung, "a counted worker idling on a channel hangs the advance (stated limit)");
}

/// A one-shot channel whose sender is another OS thread (what a blocking pool, a DNS lookup or
/// an `async-fs` read is).
struct Shot {
    v: Mutex<(Option<u32>, Option<Waker>)>,
}
struct Recv(Arc<Shot>);
impl Future for Recv {
    type Output = u32;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<u32> {
        let mut g = self.0.v.lock().expect("invariant: no holder of the lock panics");
        if let Some(v) = g.0 {
            return Poll::Ready(v);
        }
        g.1 = Some(cx.waker().clone());
        Poll::Pending
    }
}
fn off_thread(ms: u64) -> Recv {
    let s = Arc::new(Shot { v: Mutex::new((None, None)) });
    let s2 = s.clone();
    thread::spawn(move || {
        thread::sleep(Duration::from_millis(ms));
        let w = {
            let mut g = s2.v.lock().expect("invariant: no holder of the lock panics");
            g.0 = Some(7);
            g.1.take()
        };
        if let Some(w) = w {
            w.wake();
        }
    });
    Recv(s)
}

/// A task awaits a 100 ms off-thread result (a blocking-pool read): `Sim` parks until the
/// wake.
#[test]
fn a_sim_waits_for_a_task_woken_from_another_thread() {
    let o = watch(5000, || {
        let got = Arc::new(AtomicU32::new(0));
        let g = got.clone();
        Sim::run(SimClock::at_zero(), move |_sim| async move {
            g.store(off_thread(100).await, Ordering::Release);
        });
        format!("got {}", got.load(Ordering::Acquire))
    });
    assert_eq!(o, Outcome::Returned("got 7".into()));
}

/// The test joins the supervisor without advancing. The supervisor joins a sub-worker
/// parked on the clock, so nothing can ever move: the join waits, never judged.
#[test]
#[cfg_attr(
    miri,
    ignore = "hangs by design (a wait the clock does not judge); the watchdog that ends it leaves its thread behind, which Miri refuses at exit"
)]
fn a_join_chain_nobody_advances_waits() {
    let o = watch(2000, || {
        let clock = SimClock::at_zero();
        let c = clock.clone();
        let sup = clock.spawn(move || {
            let c2 = c.clone();
            let sub = c.spawn(move || c2.sleep_by(at(1000)));
            sub.join();
        });
        sup.join();
        "joined".into()
    });
    assert_eq!(o, Outcome::Hung);
}

/// An advance from a thread that did not make the clock, outside a step of the clock's
/// scenario or a `Sim`, is refused.
#[test]
fn an_advance_from_another_thread_is_refused() {
    let o = watch(5000, || {
        let clock = SimClock::at_zero();
        let c2 = clock.clone();
        let r = thread::spawn(move || c2.advance(Duration::from_secs(1))).join();
        payload_text(&*r.expect_err("the helper's advance is refused"))
    });
    assert!(matches!(&o, Outcome::Returned(m) if m.starts_with("advance a `SimClock` from the thread that made it")), "{o:?}");
}

/// A fetcher whose verb awaits an off-thread result.
#[derive(Debug)]
pub struct Fetcher<W: World = Host> {
    w: W,
}
impl<W: World> Report for Fetcher<W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|_| {});
    }
}
#[sut(world = w)]
impl<W: World> Fetcher<W> {
    /// A fetcher in world `w`.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w }
    }
    #[verb]
    pub async fn fetch(&self, ms: u64) -> u32 {
        off_thread(ms).await
    }
}

/// The same wait inside a scenario step under `run_in(&sim)` passes.
#[test]
fn a_step_awaiting_off_clock_work_under_run_in_passes() {
    let o = watch(5000, || {
        Sim::run(SimClock::at_zero(), |sim| async move {
            let s = Fetcher::scenario("world: { clock: { at: 0 } }\nsut: {}\nsteps:\n  - fetch: 100\n    out: 7\n");
            s.run_in(&sim).await;
        });
        "<passed>".into()
    });
    assert_eq!(o, Outcome::Returned("<passed>".into()));
}

/// The same scenario under plain `.run()` (no `Sim`) passes.
#[test]
fn the_same_step_under_run_passes() {
    let o = watch(5000, || {
        pollster::block_on(Fetcher::scenario("world: { clock: { at: 0 } }\nsut: {}\nsteps:\n  - fetch: 100\n    out: 7\n").run());
        "<passed>".into()
    });
    assert_eq!(o, Outcome::Returned("<passed>".into()));
}
