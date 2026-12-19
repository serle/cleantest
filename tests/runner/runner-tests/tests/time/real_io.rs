//! Real I/O and stale wakes. The clock never judges whether a wait can end, so a step that waits
//! on real I/O, however long, passes, a slow step and a later join both pass, and a hang off the
//! clock (a channel, a mutex) is ended by nextest's `slow-timeout`, not by cleantest (those
//! fixtures are `#[ignore]`d; `cargo nextest run --run-ignored only -E 'test(/^off_clock_/)'`
//! shows the termination). Ties at one deadline follow the stated bands; `await:` is checked
//! against its step; every duration reads back, past 2^64 ns too.

use std::{
    cell::{Cell, RefCell},
    future::poll_fn,
    hint,
    process::Command,
    rc::Rc,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
    task::{Poll, Waker},
    thread,
    time::{Duration, Instant},
};

use cleantest::{__private::parse_duration as parse, duration::show, prelude::*, sim_test, sut};
use cleantest_contract::Sink;
use tokio::task::spawn_blocking;
use worldports::{World, prelude::*};
use worldports_host::Host;

use super::slow_waits::Queue;
use crate::support::{NoConfig, Worker, join, start};

/// A plant with a heartbeat worker parked on the clock, and verbs that wait on real I/O.
#[derive(Debug)]
pub struct Io<W: World = Host> {
    w: W,
    beats: Arc<AtomicU32>,
    worker: Option<Worker<W, ()>>,
}
impl<W: World> Report for Io<W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("beats", &self.beats.load(Ordering::Acquire));
        });
    }
}
#[sut(world = w)]
impl<W: World> Io<W> {
    /// A plant in world `w`, its heartbeat not started.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self {
            w,
            beats: Arc::default(),
            worker: None,
        }
    }
    #[verb]
    pub fn start(&mut self) {
        let (c, b) = (self.w.clock(), self.beats.clone());
        self.worker = Some(start(&self.w, move || {
            loop {
                c.sleep_by(c.now() + Duration::from_secs(1));
                b.fetch_add(1, Ordering::AcqRel);
            }
        }));
    }
    /// Runs an external program that takes `s` seconds (a compiler, a migration, a fixture
    /// server's start): the thread is blocked in wait4, which the kernel will end.
    #[verb]
    pub fn external(&mut self, s: u32) -> u32 {
        let st = Command::new("sleep").arg(s.to_string()).status().expect("the host runs `sleep`");
        u32::from(st.success())
    }
    /// Reads a pipe whose writer (another process) writes after `s` seconds: blocked in read.
    #[verb]
    pub fn read_pipe(&mut self, s: u32) -> u32 {
        let out = Command::new("sh").arg("-c").arg(format!("sleep {s}; echo 1")).output().expect("the host runs `sh`");
        String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0)
    }
    /// The same wait, in an async verb: the blocking call on tokio's blocking pool.
    #[verb]
    pub async fn external_async(&self, s: u32) -> u32 {
        spawn_blocking(move || Command::new("sleep").arg(s.to_string()).status().map(|st| u32::from(st.success())).unwrap_or(0))
            .await
            .unwrap_or(0)
    }
}

/// A correct step never fails, however long its I/O: 1 s here, and 6 s in `slow`.
const EXTERNAL: &str = "world: { clock: { at: 0 } }\nsteps:\n  - start:\n  - external: 1\n    out: 1\n  - clock.advance: 1s\nexpect: { beats: 1 }\n";
const PIPE: &str = "world: { clock: { at: 0 } }\nsteps:\n  - start:\n  - read_pipe: 1\n    out: 1\n  - clock.advance: 1s\nexpect: { beats: 1 }\n";
const EXTERNAL_ASYNC: &str = "world: { clock: { at: 0 } }\nsteps:\n  - start:\n  - external_async: 1\n    out: 1\n  - clock.advance: 1s\nexpect: { beats: 1 }\n";

/// A step in a real blocking call (a 1 s external program) beside a parked worker passes.
#[test]
#[cfg_attr(miri, ignore = "spawns a process")]
fn a_step_running_an_external_program_passes() {
    pollster::block_on(Io::scenario(EXTERNAL).run());
}

/// Slow by design: a wait longer than any bound of seconds a clock might be given by mistake.
mod slow {
    use cleantest::prelude::*;

    use super::{EXTERNAL, Io};

    #[test]
    #[cfg_attr(miri, ignore = "spawns a process")]
    fn a_step_running_a_long_external_program_passes() {
        pollster::block_on(Io::scenario(&EXTERNAL.replace("external: 1", "external: 6")).run());
    }
}

/// A step reading a pipe the other end writes after 1 s passes.
#[test]
#[cfg_attr(miri, ignore = "spawns a process")]
fn a_step_reading_a_slow_pipe_passes() {
    pollster::block_on(Io::scenario(PIPE).run());
}

/// The async twin, the blocking call on tokio's blocking pool, passes.
#[tokio::test]
#[cfg_attr(miri, ignore = "spawns a process")]
async fn an_async_step_waiting_on_the_blocking_pool_passes() {
    Io::scenario(EXTERNAL_ASYNC).run().await;
}

/// A stuck step (`slow_waits::Queue`): the job's answer comes on a channel from a worker that
/// waits on the clock first, so it can never come.
const STUCK: &str = "world: { clock: { at: 0 } }\nsteps:\n  - job:\n    as: j\n    out: 1\n  - clock.advance: 100ms\n  - await: j\n";

/// The channel-stuck step beside a periodic thread: off the clock, never judged.
#[test]
#[ignore = "off the clock: hangs until nextest's slow-timeout ends it"]
fn off_clock_a_stuck_step_beside_a_periodic_thread() {
    thread::Builder::new()
        .name("log-flusher".into())
        .spawn(|| {
            loop {
                thread::sleep(Duration::from_secs(1));
            }
        })
        .expect("the system starts a thread");
    let _ = Queue::scenario(STUCK).try_run();
}

/// A mutex deadlock in a step: the worker started through the clock waits on a mutex the
/// step holds; the step joins it. The worker is not parked on the clock, so the clock cannot
/// see it.
#[derive(Debug)]
pub struct Lock<W: World = Host> {
    w: W,
    m: Arc<Mutex<u32>>,
}
impl<W: World> Report for Lock<W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("x", &1u32);
        });
    }
}
#[sut(world = w)]
impl<W: World> Lock<W> {
    /// A lock in world `w`.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w, m: Arc::default() }
    }
    #[verb]
    pub fn job(&mut self) -> u32 {
        let g = self.m.lock().expect("invariant: no holder of the mutex panics");
        let m = self.m.clone();
        let w = start(&self.w, move || *m.lock().expect("invariant: no holder of the mutex panics"));
        let v = join(&self.w, w);
        drop(g);
        v
    }
}
#[test]
#[ignore = "off the clock: hangs until nextest's slow-timeout ends it"]
fn off_clock_a_mutex_deadlock_in_a_step() {
    let _ = Lock::scenario("world: { clock: { at: 0 } }\nsteps:\n  - job:\n    out: 0\n").try_run();
}

/// Tie order when the first step's wait is a sim task's timer (a connection task, the
/// realistic gateway shape) and the second step's is its own sleep. Both end at 250ms.
#[derive(Debug)]
pub struct Desk<W: World = Host> {
    w: W,
    log: Rc<RefCell<Vec<String>>>,
    flag: Rc<Cell<bool>>,
    waker: Rc<RefCell<Option<Waker>>>,
}
impl<W: World> Report for Desk<W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("log", &*self.log.borrow());
        });
    }
}
#[sut(world = w)]
impl<W: World> Desk<W> {
    /// A desk in world `w`, its log empty.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self {
            w,
            log: Default::default(),
            flag: Default::default(),
            waker: Default::default(),
        }
    }
    /// The answer comes from the connection task, at 250ms.
    #[verb]
    pub async fn via_task(&self) -> u32 {
        let (f, w) = (self.flag.clone(), self.waker.clone());
        poll_fn(move |cx| {
            if f.get() {
                Poll::Ready(())
            } else {
                *w.borrow_mut() = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await;
        self.log.borrow_mut().push("via_task".into());
        1
    }
    /// Its own sleep, to 250ms.
    #[verb]
    pub async fn direct(&self) -> u32 {
        let c = self.w.clock();
        let s = c.now();
        c.sleep_by_async(s + Duration::from_millis(250)).await;
        self.log.borrow_mut().push("direct".into());
        2
    }
}
const TIE2: &str = "world: { clock: { at: 0 } }
steps:
  - via_task:
    as: a
    out: 1
  - direct:
    as: b
    out: 2
  - clock.advance: 300ms
  - await: a
  - await: b
expect: { log: [direct, via_task] }
";
/// At 250ms the second step's own sleep (the step band) fires before the connection task's
/// timer (the band of every other wait), so `direct` completes first: the stated rule.
#[sim_test]
async fn a_task_timer_ties_after_a_steps_own_sleep(sim: Sim) {
    let log = Rc::new(RefCell::new(vec![]));
    let flag = Rc::new(Cell::new(false));
    let waker: Rc<RefCell<Option<Waker>>> = Rc::default();
    let (c, f, w) = (sim.clock(), flag.clone(), waker.clone());
    let _task = sim.spawn(async move {
        c.sleep_by_async(c.now() + Duration::from_millis(250)).await;
        f.set(true);
        if let Some(w) = w.borrow_mut().take() {
            w.wake();
        }
    });
    let s = Desk::scenario(TIE2);
    let start = Desk { w: s.world(), log, flag, waker };
    s.with_sut(start).run_in(&sim).await;
}

/// `await:` attacks on a venue whose verb completes at 250ms.
#[derive(Debug)]
pub struct Hop<W: World = Host> {
    w: W,
}
impl<W: World> Report for Hop<W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("x", &1u32);
        });
    }
}
#[sut(world = w)]
impl<W: World> Hop<W> {
    /// A venue in world `w`.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w }
    }
    #[verb]
    pub async fn hop(&self, ms: u64) -> u64 {
        let c = self.w.clock();
        let s = c.now();
        c.sleep_by_async(s + Duration::from_millis(ms)).await;
        ms
    }
}
async fn outcome(y: &str) -> String {
    Hop::scenario(y).try_run().await.err().map(|f| f.to_string()).unwrap_or_else(|| "<passed>".into())
}

/// `await:` names the `await:` that checks an outcome already; a named step that completed
/// at once has completed; an `await:` before its step is a load error.
#[tokio::test]
async fn an_await_is_checked_against_its_step_and_its_place() {
    let r = outcome("world: { clock: { at: 0 } }\nsteps:\n  - hop: 100\n    as: b\n  - clock.advance: 200ms\n  - await: b\n    out: 100\n  - await: b\n    out: 100\n").await;
    expect(&r).contains_substring("steps[3] `await: b`: steps[2] `await: b` checks its `out:` already");
    let r = outcome("world: { clock: { at: 0 } }\nsteps:\n  - hop: 0\n    as: b\n  - await: b\n    out: 0\n").await;
    expect(&r).eq("<passed>");
    let r = outcome("world: { clock: { at: 0 } }\nsteps:\n  - await: b\n    out: 1\n  - hop: 100\n    as: b\n    out: 100\n  - clock.advance: 200ms\n").await;
    expect(&r)
        .contains_substring("failed: the scenario did not load")
        .contains_substring("steps[0] `await: b`: no earlier step is named `b`");
}

/// A plant whose steps run a slow external program and then join a short CPU job.
#[derive(Debug)]
pub struct Stale<W: World = Host> {
    w: W,
    worker: Option<Worker<W, ()>>,
}
impl<W: World> Report for Stale<W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("x", &1u32);
        });
    }
}
#[sut(world = w)]
impl<W: World> Stale<W> {
    /// A plant in world `w`, its worker not started.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w, worker: None }
    }
    #[verb]
    pub fn start(&mut self) {
        let c = self.w.clock();
        self.worker = Some(start(&self.w, move || {
            loop {
                c.sleep_by(c.now() + Duration::from_secs(1));
            }
        }));
    }
    /// Runs an external program of 0.6 s.
    #[verb]
    pub fn external(&mut self) -> u32 {
        let st = Command::new("sleep").arg("0.6").status().expect("the host runs `sleep`");
        u32::from(st.success())
    }
    /// Hands 50 ms of CPU work to a clock thread and joins it (no clock wait at all).
    #[verb]
    pub fn offload(&mut self) -> u32 {
        let w = start(&self.w, || {
            let t = Instant::now();
            while t.elapsed() < Duration::from_millis(50) {
                hint::spin_loop();
            }
            7
        });
        join(&self.w, w)
    }
}
/// A 0.6 s external program, then a step that joins a 50 ms CPU job: both pass.
#[test]
#[cfg_attr(miri, ignore = "spawns a process")]
fn a_slow_step_then_a_join_both_pass() {
    Stale::scenario("world: { clock: { at: 0 } }\nsteps:\n  - start:\n  - external:\n    out: 1\n  - offload:\n    out: 7\n").run();
}

/// An advance whose woken worker runs a 1 s external program before it parks again waits
/// for it.
#[test]
#[cfg_attr(miri, ignore = "spawns a process")]
fn an_advance_waits_for_a_worker_in_io() {
    let clock = SimClock::at_zero();
    let c = clock.clone();
    let w = clock.spawn(move || {
        c.sleep_by(c.now() + Duration::from_secs(1));
        let _ = Command::new("sleep").arg("1").status();
        c.sleep_by(c.now() + Duration::from_secs(1));
    });
    clock.advance(Duration::from_secs(1));
    clock.advance(Duration::from_secs(1));
    w.join();
}

/// Every `Duration` reads back, `Duration::MAX` included.
#[test]
fn every_duration_round_trips() {
    for d in [
        Duration::MAX,
        Duration::from_secs(u64::MAX / 1000),
        Duration::from_nanos(u64::MAX),
        Duration::from_millis(1500),
        Duration::ZERO,
    ] {
        expect(&parse(&show(d)).ok().map(|p| p == d)).eq(Some(true));
    }
    expect(&parse("18446744073709551616000000000ns").is_err()).eq(true);
}
