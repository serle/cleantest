//! Waits: the clock and `Sim` never judge whether a wait can end. A step in flight is waited for
//! at its `await:` and at the end of the script, whoever wakes it; a wait nothing ends lasts
//! until the test runner's timeout, and prints one note naming what it waits for. Only refusals
//! certain by construction stay: an advance from a thread that neither made the clock nor
//! performs a step of the scenario whose clock it is, and a sync wait on a clock nothing moves.

use std::{
    cell::Cell,
    env,
    future::{pending, poll_fn},
    hint,
    pin::Pin,
    process::{Command, Stdio},
    rc::Rc,
    sync::{Arc, Condvar, Mutex},
    task::{Context, Poll, Waker},
    thread,
    time::{Duration, Instant},
};

use cleantest::{Sim, prelude::*, sim_test, sut};
use cleantest_contract::__private::RunnerWorld;
use programs::{
    blotter::{Blotter, BlotterConfig},
    gateway::Gateway,
};
use serde::Deserialize;
use worldports::{Clock, Timestamp, WallTime, World};
use worldports_host::Host;

use crate::support::{
    NoConfig, caught,
    hang::{Outcome, watch},
    payload_text,
};

/// Returns the instant `ms` milliseconds after the epoch.
fn at(ms: u64) -> Timestamp {
    Timestamp::from_nanos(ms * 1_000_000)
}

/// A one-shot slot: the receiver stores its waker; the sender sets the value and wakes it.
#[derive(Default)]
struct Slot<T> {
    v: Option<T>,
    w: Option<Waker>,
}
type Shared<T> = Arc<Mutex<Slot<T>>>;
fn send<T>(s: &Shared<T>, v: T) {
    let w = {
        let mut g = s.lock().expect("invariant: no holder of the lock panics");
        g.v = Some(v);
        g.w.take()
    };
    if let Some(w) = w {
        w.wake();
    }
}
struct Recv<T>(Shared<T>);
impl<T> Future for Recv<T> {
    type Output = T;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let mut g = self.0.lock().expect("invariant: no holder of the lock panics");
        if let Some(v) = g.v.take() {
            return Poll::Ready(v);
        }
        g.w = Some(cx.waker().clone());
        Poll::Pending
    }
}

// ---- Who advances

/// A SUT that holds a clock it did not get from the scenario (a replay driver), and moves it.
#[derive(Debug, Deserialize, Report)]
pub struct Replay {
    #[serde(skip)]
    #[report(skip)]
    ext: SimClock,
    moved: u32,
}
#[sut]
impl Replay {
    /// Waits `ms` of wall time, then moves the external clock by 1 s.
    #[verb]
    pub fn replay(&mut self, ms: u64) -> u32 {
        thread::sleep(Duration::from_millis(ms));
        self.ext.advance(Duration::from_secs(1));
        self.moved += 1;
        self.moved
    }
}

/// A step on another thread may not advance a clock that is not its scenario's: refused.
/// The maker's wait on that clock is never judged: it waits (here, for ever).
#[test]
#[cfg_attr(miri, ignore = "the watched run stays parked on the clock")]
fn a_step_may_not_advance_a_clock_that_is_not_its_scenarios() {
    let o = watch(1500, || {
        let clock = SimClock::at_zero();
        let ext = clock.clone();
        thread::spawn(move || Replay::scenario("steps:\n  - replay: 100\n    out: 1\n").with_sut(Replay { ext, moved: 0 }).try_run());
        clock.sleep_by(at(1000));
        "woke".into()
    });
    assert_eq!(o, Outcome::Hung, "the maker waits");
    let clock = SimClock::at_zero();
    let ext = clock.clone();
    let r = thread::spawn(move || Replay::scenario("steps:\n  - replay: 0\n    out: 1\n").with_sut(Replay { ext, moved: 0 }).try_run()).join();
    let m = payload_text(&*r.expect_err("the step's advance is refused"));
    assert!(
        m.starts_with("advance a `SimClock` from the thread that made it (the test's), or from a step of the scenario whose clock it is"),
        "{m}"
    );
    assert_eq!(clock.now(), Timestamp::ZERO);
}

/// The exemption names the clock. On a thread that did not make the clock, an advance is
/// allowed inside a step of the scenario whose clock it is (`in_step`, the runner's hidden
/// scope), and refused outside one, or inside a step of another clock's scenario.
#[test]
fn the_step_exemption_names_the_scenarios_clock() {
    let (clock, other) = (SimClock::at_zero(), SimClock::at_zero());
    let r = thread::spawn(move || {
        clock.in_step(7, || clock.advance(Duration::from_millis(5)));
        let refused = |f: Box<dyn FnOnce() + Send>| caught(f);
        let (c1, c2, o) = (clock.clone(), clock.clone(), other.clone());
        let outside = refused(Box::new(move || c1.advance(Duration::from_millis(5))));
        let foreign = refused(Box::new(move || o.in_step(8, || c2.advance(Duration::from_millis(5)))));
        (clock.now().to_string(), outside, foreign)
    })
    .join()
    .expect("invariant: every refusal is caught on the thread");
    assert_eq!(r.0, "t+0.005s");
    assert!(r.1.starts_with("advance a `SimClock` from the thread that made it"), "{}", r.1);
    assert!(r.2.starts_with("advance a `SimClock` from the thread that made it"), "{}", r.2);
}

/// A SUT that moves its own clock: the scenario's (a world whose clock is a `SimClock`).
#[derive(Debug, Report)]
pub struct Driver<W: World = Host> {
    #[report(skip)]
    w: W,
    moved: u32,
}
#[sut]
impl<W: World<Clock = SimClock>> Driver<W> {
    /// A driver in world `w`.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w, moved: 0 }
    }
    /// Moves the scenario's clock by `ms`.
    #[verb]
    pub fn drive(&mut self, ms: u64) -> String {
        self.w.clock().advance(Duration::from_millis(ms));
        self.moved += 1;
        self.w.clock().now().to_string()
    }
}

/// A step of the scenario whose clock it is may advance it: in a scenario, the verb moves
/// its own clock.
#[test]
fn a_step_may_advance_its_own_scenarios_clock() {
    Driver::scenario("world: { clock: { at: 0 } }\nsteps:\n  - drive: 250\n    out: \"t+0.25s\"\n").run();
}

// ---- No waker count

/// A `Sim` task woken by a `std::thread` at any moment is never judged: 30,000 rounds of a
/// slot filled after 0–16 µs all complete (the count that raced the wake is gone).
#[test]
fn a_task_woken_from_another_thread_always_completes() {
    let rounds: u32 = if cfg!(miri) { 40 } else { 30_000 };
    let o = watch(120_000, move || {
        let done = Rc::new(Cell::new(0u32));
        let d = done.clone();
        Sim::run(SimClock::at_zero(), move |_sim| async move {
            for i in 0..rounds {
                let s: Shared<u32> = Arc::default();
                let s2 = s.clone();
                let spin = u64::from(i % 64);
                thread::spawn(move || {
                    let t = Instant::now();
                    while t.elapsed() < Duration::from_nanos(spin * 250) {
                        hint::spin_loop();
                    }
                    send(&s2, i);
                });
                assert_eq!(Recv(s).await, i);
                d.set(i + 1);
            }
        });
        format!("{} rounds", done.get())
    });
    assert_eq!(o, Outcome::Returned(format!("{rounds} rounds")));
}

// ---- A reply off the clock

/// A client whose request is answered off the clock (a `std::thread` after 20 ms, or a tokio
/// task at once), raced against a 5 s timeout on its clock.
#[derive(Debug, Report)]
pub struct Client<W: World = Host> {
    #[report(skip)]
    w: W,
    answered: u32,
}

async fn race<C: Clock>(clock: &C, rx: Recv<u32>) -> u32 {
    let mut rx = Box::pin(rx);
    let mut to = Box::pin(clock.sleep_by_async(clock.now() + Duration::from_secs(5)));
    poll_fn(|cx| {
        if let Poll::Ready(v) = rx.as_mut().poll(cx) {
            return Poll::Ready(v);
        }
        if to.as_mut().poll(cx).is_ready() {
            return Poll::Ready(0);
        }
        Poll::Pending
    })
    .await
}

#[sut]
impl<W: World> Client<W> {
    /// A client in world `w`.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w, answered: 0 }
    }
    /// Asks a worker thread; it answers 7 after 20 ms of wall time. 0 on a 5 s timeout.
    #[verb]
    pub async fn ask_thread(&self) -> u32 {
        let s: Shared<u32> = Arc::default();
        let s2 = s.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(20));
            send(&s2, 7);
        });
        race(&self.w.clock(), Recv(s)).await
    }
    /// Asks a worker thread that answers 7 only once the test opens `GATE`. 0 on a 5 s timeout.
    #[verb]
    pub async fn ask_gated(&self) -> u32 {
        let s: Shared<u32> = Arc::default();
        let s2 = s.clone();
        thread::spawn(move || {
            let (open, cv) = &GATE;
            let mut g = open.lock().expect("invariant: no holder of the gate panics");
            while !*g {
                g = cv.wait(g).expect("invariant: no holder of the gate panics");
            }
            drop(g);
            send(&s2, 7);
        });
        race(&self.w.clock(), Recv(s)).await
    }
    /// Asks a tokio task, which answers 7 at once. 0 on a 5 s timeout.
    #[verb]
    pub async fn ask_task(&self) -> u32 {
        let s: Shared<u32> = Arc::default();
        let s2 = s.clone();
        tokio::spawn(async move { send(&s2, 7) });
        race(&self.w.clock(), Recv(s)).await
    }
}

/// The reply comes from a thread; the step is in flight (it waits on its timeout)
/// and completes off the clock, at the end of the script or at its `await:`.
#[test]
fn a_reply_from_a_thread_raced_with_a_clock_timeout_passes() {
    pollster::block_on(Client::scenario("world: { clock: { at: 0 } }\nsteps:\n  - ask_thread:\n    out: 7\n").run());
    pollster::block_on(Client::scenario("world: { clock: { at: 0 } }\nsteps:\n  - ask_thread:\n    as: a\n  - await: a\n    out: 7\nexpect: { .. }\n").run());
}

/// The reply comes from a task on the test's own executor, which runs while the
/// runner waits.
#[tokio::test]
async fn a_reply_from_a_tokio_task_raced_with_a_clock_timeout_passes() {
    Client::scenario("world: { clock: { at: 0 } }\nsteps:\n  - ask_task:\n    out: 7\n").run().await;
    Client::scenario("world: { clock: { at: 0 } }\nsteps:\n  - ask_task:\n    as: a\n  - await: a\n    out: 7\nexpect: { .. }\n")
        .run()
        .await;
}

/// The same under a `Sim`, where the runner's waits park the `Sim` until the wake.
#[sim_test]
async fn a_reply_from_a_thread_under_run_in_passes(sim: Sim) {
    Client::scenario("world: { clock: { at: 0 } }\nsteps:\n  - ask_thread:\n    out: 7\n").run_in(&sim).await;
    Client::scenario("world: { clock: { at: 0 } }\nsteps:\n  - ask_thread:\n    as: a\n  - await: a\n    out: 7\nexpect: { .. }\n")
        .run_in(&sim)
        .await;
}

/// Opened by the test once its scenario has ended, so the gated reply comes after the timeout
/// whatever the machine's speed.
static GATE: (Mutex<bool>, Condvar) = (Mutex::new(false), Condvar::new());

/// The timeout still wins when the script advances past it before the reply comes.
#[test]
fn the_clock_timeout_wins_when_the_script_advances_past_it() {
    pollster::block_on(Client::scenario("world: { clock: { at: 0 } }\nsteps:\n  - ask_gated:\n    out: 0\n  - clock.advance: 5s\n").run());
    *GATE.0.lock().expect("invariant: no holder of the gate panics") = true;
    GATE.1.notify_all();
}

// ---- Waits nothing ends

/// Two `Sim` tasks each waiting on a slot only the other fills wait for ever.
#[test]
#[cfg_attr(miri, ignore = "the watched run stays parked")]
fn two_sim_tasks_waiting_on_each_other_wait() {
    let o = watch(1000, || {
        Sim::run(SimClock::at_zero(), |sim| async move {
            let a: Shared<u32> = Arc::default();
            let b: Shared<u32> = Arc::default();
            let (a2, b2) = (a.clone(), b.clone());
            let _task = sim.spawn(async move {
                let v = Recv(b2).await;
                send(&a2, v);
            });
            let _ = Recv(a).await;
            drop(b);
        });
        "returned".into()
    });
    assert_eq!(o, Outcome::Hung);
}

/// A worker started through the clock that waits with `block_on(clock.sleep_by_async(t))` is
/// busy as far as the clock knows (a `block_on` may be selecting on I/O), so an advance waits
/// for it; with `sleep_by` it is parked, and the advance fires it.
#[test]
#[cfg_attr(miri, ignore = "the watched run stays parked")]
fn a_worker_blocking_on_the_clocks_own_sleep_holds_the_advance() {
    let o = watch(1000, || {
        let clock = SimClock::at_zero();
        let c = clock.clone();
        let w = clock.spawn(move || pollster::block_on(c.sleep_by_async(c.now() + Duration::from_secs(1))));
        clock.advance(Duration::from_secs(1));
        w.join();
        "joined".into()
    });
    assert_eq!(o, Outcome::Hung);
    let clock = SimClock::at_zero();
    let c = clock.clone();
    let w = clock.spawn(move || c.sleep_by(c.now() + Duration::from_secs(1)));
    clock.advance(Duration::from_secs(1));
    w.join();
    assert_eq!(clock.now(), at(1000));
}

/// A step nothing can wake.
#[derive(Debug, Report)]
pub struct Stuck<W: World = Host> {
    #[report(skip)]
    w: W,
}
#[sut]
impl<W: World> Stuck<W> {
    /// A stuck SUT in world `w`.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w }
    }
    #[verb]
    pub async fn hang(&self) {
        pending::<()>().await;
    }
}

/// Under `run_in`, a step nothing can wake waits; nothing reports it.
#[test]
#[cfg_attr(miri, ignore = "the watched run stays parked")]
fn a_step_nothing_can_wake_under_run_in_waits() {
    let o = watch(1000, || {
        Sim::run(SimClock::at_zero(), |sim| async move {
            let _ = Stuck::scenario("world: { clock: { at: 0 } }\nsteps:\n  - hang:\n").try_run_in(&sim).await;
        });
        "returned".into()
    });
    assert_eq!(o, Outcome::Hung);
}

// ---- `.with_sut` keeps its world and clock

/// A world SUT the test built in the scenario's world keeps that world, and its clock.
#[test]
fn with_sut_keeps_the_scenarios_world_and_clock() {
    let s = Blotter::scenario("world: { clock: { at: 2026-12-04T22:00:00Z } }\nsteps:\n  - place: { price: 4.1, qty: 1, tif: day }\n    out: 1\n");
    let w = s.world();
    let close = WallTime::parse_rfc3339("2026-12-04T21:00:00Z").expect("a literal RFC 3339 time");
    let b = Blotter::in_world(w.clone(), BlotterConfig { close });
    let back = s.with_sut(b).run_into();
    assert!(back.world().is_same(&w), "the scenario's world");
    assert_eq!(World::clock(back.world()).wall_now().to_string(), "2026-12-04T22:00:00.000000000Z");
    assert!(!back.is_live(1), "a day order placed after the close is not live");
}

/// A start built in another scenario's world is refused before any step: its clock and files
/// are not this scenario's.
#[test]
fn a_start_from_another_world_is_refused() {
    let other = Scenario::from_yaml("world: { clock: { at: 0 } }");
    let close = WallTime::parse_rfc3339("2026-12-04T21:00:00Z").expect("a literal RFC 3339 time");
    let b = Blotter::in_world(other.world(), BlotterConfig { close });
    let s = Blotter::scenario("world: { clock: { at: 0 } }\nsteps:\n  - place: { price: 4.1, qty: 1, tif: day }\n    out: 1\n");
    let _ = s.world();
    let f = s.with_sut(b).try_run().unwrap_err().to_string();
    expect(&f).contains_substring("`.with_sut(..)`: the start was built in this test's world 0, not this scenario's (its world 1)");
    expect(&f).contains_substring("not this scenario's");
    drop(other);
}

// ---- The wait note

/// A sync SUT whose verb waits 100 ms on the clock.
#[derive(Debug, Report)]
pub struct Pacer<W: World = Host> {
    #[report(skip)]
    w: W,
    sent: u32,
}
/// A pacer's configuration: what it has sent so far.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PacerConfig {
    sent: u32,
}
#[sut]
impl<W: World> Pacer<W> {
    /// A pacer in world `w` that has sent `cfg.sent`.
    pub fn in_world(w: W, cfg: PacerConfig) -> Self {
        Self { w, sent: cfg.sent }
    }
    #[verb]
    pub fn send(&mut self, n: u32) -> u32 {
        let c = self.w.clock();
        c.sleep_by(c.now() + Duration::from_millis(100));
        self.sent += n;
        self.sent
    }
}

#[tokio::test]
#[ignore = "waits for ever on purpose: the async wait note (run by `the_wait_note_names_the_step_and_the_fix`)"]
async fn note_async_no_clock_key() {
    let _ = Gateway::scenario("sut: { latency: 250ms }\nsteps:\n  - place_sell: { price: 12.25, qty: 3 }\n    out: { id: 1, .. }\n")
        .try_run()
        .await;
}

/// A sync step that waits on the frozen clock (no `world.clock`) is refused at
/// once, with the note's fix: nothing can move that clock, so the wait could never end.
#[test]
fn a_sync_wait_on_the_frozen_clock_is_refused_at_once() {
    let f = Pacer::scenario("sut: { sent: 0 }\nsteps:\n  - send: 2\n    out: 2\n").try_run().unwrap_err().to_string();
    expect(&f).contains_substring(
        "at steps[0] `send`: the step waits on the clock (it waits on the clock until t+0.1s), and the scenario's world declares no clock, so its clock stays at 0 and nothing moves it: the wait could never end, so it is refused (to move it, write `world: { clock: { at: 0 } }` and a `clock.advance:` step before this point)",
    );
}

#[sim_test(at = "2026-12-04T14:30:00Z")]
#[ignore = "waits for ever on purpose: the run_in wait note (run by `the_wait_note_names_the_step_and_the_fix`)"]
async fn note_run_in_no_clock_key(sim: Sim) {
    let _ = Gateway::scenario("sut: { latency: 250ms }\nsteps:\n  - place_sell: { price: 12.25, qty: 3 }\n    out: { id: 1, .. }\n")
        .try_run_in(&sim)
        .await;
}

/// What an ignored fixture prints on stderr in its first second: it is still waiting then, and
/// is killed.
fn first_second(name: &str) -> String {
    let mut child = Command::new(env::current_exe().expect("invariant: a running test binary has a path"))
        .args([format!("time::waits::{name}").as_str(), "--exact", "--ignored", "--nocapture"])
        .stderr(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .expect("the test binary runs as a child");
    thread::sleep(Duration::from_millis(1500));
    assert!(child.try_wait().expect("the child can be polled").is_none(), "{name} ended; it waits for ever");
    child.kill().expect("the child is still running");
    let out = child.wait_with_output().expect("the killed child is reaped");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

/// The note of an async wait; the hint about the clock is given only when the runner
/// made the clock, and it never advises a form that fails to load. (A sync step's wait on that
/// clock is refused at once.)
#[test]
#[cfg_attr(miri, ignore = "runs the test binary in a child process")]
fn the_wait_note_names_the_step_and_the_fix() {
    let hint =
        "; the scenario's world declares no clock, so the sut's clock stays at 0 and no step moves it (to move it, write `world: { clock: { at: 0 } }` and a `clock.advance:` step before this point)";
    let a = first_second("note_async_no_clock_key");
    assert!(
        a.contains(&format!(
            "cleantest: the scenario's end waits for steps[0] `place_sell`, in flight (the clock is at t+0s, deadlines pending at t+0.25s); a wait nothing ends lasts until the test runner's timeout{hint}"
        )),
        "{a}"
    );
    let r = first_second("note_run_in_no_clock_key");
    assert!(
        r.contains(
            "cleantest: the scenario's end waits for steps[0] `place_sell`, in flight (the clock is at t+0s, deadlines pending at t+0.25s); a wait nothing ends lasts until the test runner's timeout\n"
        ),
        "{r}"
    );
    assert!(!r.contains("declares no clock"), "{r}");
}
