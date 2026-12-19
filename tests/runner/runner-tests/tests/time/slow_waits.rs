//! Slow steps and waits nothing ends: a slow step is only slow; a wait nothing ends (on the
//! clock with no advance left, or off it: a spawned task's join handle, a `block_on`, a channel)
//! is never judged, and nextest's `slow-timeout` ends its hang (the off-clock fixtures are
//! `#[ignore]`d: `cargo nextest run --run-ignored only -E 'test(/^off_clock_/)'` shows the
//! termination; the others are watched, `support/hang.rs`); ties at one deadline go in step send
//! order, `await:` checks completion and not the value, a dropped sleep releases its waker, and
//! an unpaused `TokioClock` names the fix.

use std::{
    cell::RefCell,
    hint,
    sync::{
        Arc,
        atomic::{AtomicU32, AtomicUsize, Ordering},
        mpsc::{self, Sender},
    },
    task::{Context, Wake, Waker},
    time::{Duration, Instant},
};

use cleantest::{prelude::*, sim_test, sut};
use cleantest_contract::Sink;
use tokio::runtime;
use worldports::{World, prelude::*};
use worldports_host::{Host, SystemClock, TokioClock};

use crate::support::{
    NoConfig, Worker,
    hang::{Outcome, watch},
    join, report_async, start,
};

/// Computes for `ms` of wall time, touching no clock.
fn busy(ms: u64) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_millis(ms) {
        hint::spin_loop();
    }
}

/// A venue whose two verbs both complete at 250ms: one in two hops, one in one.
#[derive(Debug)]
pub struct Venue<W: World = Host> {
    w: W,
    log: RefCell<Vec<String>>,
}
impl<W: World> Report for Venue<W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("log", &*self.log.borrow());
        });
    }
}
#[sut(world = w)]
impl<W: World> Venue<W> {
    /// A venue in world `w`, its log empty.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w, log: RefCell::default() }
    }
    /// Goes out at 100ms and is back at 250ms.
    #[verb]
    pub async fn two_hop(&self) -> u32 {
        let c = self.w.clock();
        let s = c.now();
        c.sleep_by_async(s + Duration::from_millis(100)).await;
        c.sleep_by_async(s + Duration::from_millis(250)).await;
        self.log.borrow_mut().push("two_hop".into());
        1
    }
    /// Is back at 250ms.
    #[verb]
    pub async fn one_hop(&self) -> u32 {
        let c = self.w.clock();
        let s = c.now();
        c.sleep_by_async(s + Duration::from_millis(250)).await;
        self.log.borrow_mut().push("one_hop".into());
        2
    }
}

const TIE: &str = "world: { clock: { at: 0 } }
steps:
  - two_hop:
    as: a
    out: 1
  - one_hop:
    as: b
    out: 2
  - clock.advance: 300ms
  - await: a
  - await: b
expect: { log: [two_hop, one_hop] }
";

/// A plant with a heartbeat worker started through the clock, and a slow (CPU-bound) verb.
#[derive(Debug)]
pub struct Plant<W: World = Host> {
    w: W,
    beats: Arc<AtomicU32>,
    worker: Option<Worker<W, ()>>,
}
impl<W: World> Report for Plant<W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("beats", &self.beats.load(Ordering::Acquire));
        });
    }
}
#[sut(world = w)]
impl<W: World> Plant<W> {
    /// A plant in world `w`, its heartbeat not started.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self {
            w,
            beats: Arc::default(),
            worker: None,
        }
    }
    /// Starts the heartbeat: one beat a second of the clock.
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
    /// Computes slowly on purpose (`ms` of wall time); it touches no clock.
    #[verb]
    pub fn crunch(&mut self, ms: u64) -> u64 {
        busy(ms);
        ms
    }
    /// Computes slowly on purpose, as an async verb.
    #[verb]
    pub async fn crunch_async(&self, ms: u64) -> u64 {
        busy(ms);
        ms
    }
}

/// The same plant with only sync verbs (`Mode = Blocking`).
#[derive(Debug)]
pub struct Mill<W: World = Host> {
    w: W,
    beats: Arc<AtomicU32>,
    worker: Option<Worker<W, ()>>,
}
impl<W: World> Report for Mill<W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("beats", &self.beats.load(Ordering::Acquire));
        });
    }
}
#[sut(world = w)]
impl<W: World> Mill<W> {
    /// A plant in world `w`, its heartbeat not started.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self {
            w,
            beats: Arc::default(),
            worker: None,
        }
    }
    /// Starts the heartbeat: one beat a second of the clock.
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
    /// Beats once at the next second, then the worker ends (so no thread outlives the test, which
    /// Miri requires).
    #[verb]
    pub fn start_once(&mut self) {
        let (c, b) = (self.w.clock(), self.beats.clone());
        self.worker = Some(start(&self.w, move || {
            c.sleep_by(c.now() + Duration::from_secs(1));
            b.fetch_add(1, Ordering::AcqRel);
        }));
    }
    /// Computes slowly on purpose (`ms` of wall time); it touches no clock.
    #[verb]
    pub fn crunch(&mut self, ms: u64) -> u64 {
        busy(ms);
        ms
    }
    /// Runs `n` rounds of arithmetic: about a millisecond natively for n = 1,000,000.
    #[verb]
    pub fn work(&mut self, n: u64) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        for i in 0..hint::black_box(n) {
            h = (h ^ i).wrapping_mul(0x100_0000_01b3);
        }
        hint::black_box(h);
        n
    }
}

/// An async SUT whose verb hands its wait to a task it spawns on the test's runtime.
#[derive(Debug, Report)]
pub struct Spawner<W: World = Host> {
    #[report(skip)]
    w: W,
    n: u32,
}
#[sut]
impl<W: World> Spawner<W> {
    /// A spawner in world `w`.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w, n: 0 }
    }
    /// Makes a round trip on a spawned task (a connection task, as real gateways have).
    #[verb]
    pub async fn ask(&self) -> u32 {
        let c = self.w.clock();
        tokio::spawn(async move {
            c.sleep_by_async(c.now() + Duration::from_millis(100)).await;
            7
        })
        .await
        .expect("invariant: the spawned task neither panics nor is cancelled")
    }
    /// Waits as a sync verb over an async client does: `block_on` of the clock's own future.
    #[verb]
    pub fn ask_blocking(&mut self) -> u32 {
        let c = self.w.clock();
        pollster::block_on(c.sleep_by_async(c.now() + Duration::from_millis(100)));
        7
    }
}

#[tokio::test]
async fn ties_go_in_send_order_when_the_first_step_re_arms() {
    Venue::scenario(TIE).run().await;
}

#[sim_test]
async fn ties_go_in_send_order_under_run_in(sim: Sim) {
    Venue::scenario(TIE).run_in(&sim).await;
}

#[test]
fn ordinary_cpu_work_beside_a_parked_worker_passes() {
    // The worker is parked on the clock while the step computes 10^6 rounds (about 1 ms natively,
    // tens of seconds under Miri): a slow step, never a stall.
    Mill::scenario("world: { clock: { at: 0 } }\nsteps:\n  - start_once:\n  - work: 1000000\n    out: 1000000\n  - clock.advance: 1s\nexpect: { beats: 1 }\n").run();
}

#[test]
#[cfg_attr(miri, ignore = "1 s of wall time")]
fn a_slow_sync_step_beside_a_parked_worker_passes() {
    Mill::scenario("world: { clock: { at: 0 } }\nsteps:\n  - start:\n  - crunch: 1000\n    out: 1000\n  - clock.advance: 1s\nexpect: { beats: 1 }\n").run();
}

#[tokio::test]
#[cfg_attr(miri, ignore = "1 s of wall time")]
async fn a_slow_async_step_beside_a_parked_worker_passes() {
    Plant::scenario("world: { clock: { at: 0 } }\nsteps:\n  - start:\n  - crunch_async: 1000\n    out: 1000\n  - clock.advance: 1s\nexpect: { beats: 1 }\n")
        .run()
        .await;
}

/// Off the clock: the step awaits a spawned task's join handle, which the clock cannot see (the
/// task could equally wait on I/O). Never judged; nextest ends the hang.
#[test]
#[ignore = "off the clock: hangs until nextest's slow-timeout ends it"]
fn off_clock_an_async_step_waiting_on_a_spawned_task() {
    let rt = runtime::Builder::new_current_thread().enable_time().build().expect("a current-thread runtime with time builds");
    rt.block_on(async {
        let _ = Spawner::scenario("world: { clock: { at: 0 } }\nsteps:\n  - ask:\n    as: a\n    out: 7\n  - clock.advance: 100ms\n  - await: a\n")
            .try_run()
            .await;
    });
}

/// Off the clock: a `block_on` parks the step's thread in its executor, where a timeout on the
/// clock and a read could both be pending; the clock cannot tell. Never judged.
#[test]
#[ignore = "off the clock: hangs until nextest's slow-timeout ends it"]
fn off_clock_a_sync_step_blocking_on_the_clocks_future() {
    let _ = pollster::block_on(Spawner::scenario("world: { clock: { at: 0 } }\nsteps:\n  - ask_blocking:\n    as: a\n    out: 7\n  - clock.advance: 100ms\n  - await: a\n").try_run());
}

/// The same sync verb on a type whose verbs are all sync (`Mode = Blocking`).
#[derive(Debug, Report)]
pub struct Client<W: World = Host> {
    #[report(skip)]
    w: W,
    n: u32,
}
#[sut]
impl<W: World> Client<W> {
    /// A client in world `w`.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w, n: 0 }
    }
    /// Waits as a sync verb over an async client does: `block_on` of the clock's own future.
    #[verb]
    pub fn ask_blocking(&mut self) -> u32 {
        let c = self.w.clock();
        pollster::block_on(c.sleep_by_async(c.now() + Duration::from_millis(100)));
        7
    }
}

#[test]
#[ignore = "off the clock: hangs until nextest's slow-timeout ends it"]
fn off_clock_a_sync_step_of_a_blocking_type_blocking_on_the_clocks_future() {
    let _ = Client::scenario("world: { clock: { at: 0 } }\nsteps:\n  - ask_blocking:\n    as: a\n    out: 7\n  - clock.advance: 100ms\n  - await: a\n").try_run();
}

/// A sync verb that waits on a channel its worker sends on after a clock wait; the SUT keeps a
/// sender of its own (a pool's shared queue), so nothing closes it.
#[derive(Debug)]
pub struct Queue<W: World = Host> {
    w: W,
    tx: Option<Sender<u32>>,
}
impl<W: World> Report for Queue<W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("open", &self.tx.is_some());
        });
    }
}
#[sut(world = w)]
impl<W: World> Queue<W> {
    /// A queue in world `w`, closed.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w, tx: None }
    }
    /// Hands a job to a worker that answers after 100ms of the clock; wait for the answer.
    #[verb]
    pub fn job(&mut self) -> u32 {
        let (tx, rx) = mpsc::channel();
        self.tx = Some(tx.clone());
        let c = self.w.clock();
        let _w = start(&self.w, move || {
            c.sleep_by(c.now() + Duration::from_millis(100));
            let _ = tx.send(1);
        });
        rx.recv().unwrap_or(0)
    }
}

/// Off the clock: the step waits on a channel; the worker that would send is parked on the
/// clock. The clock cannot see the channel. Never judged; nextest ends the hang.
#[test]
#[ignore = "off the clock: hangs until nextest's slow-timeout ends it"]
fn off_clock_a_step_blocked_on_a_channel() {
    let _ = Queue::scenario("world: { clock: { at: 0 } }\nsteps:\n  - job:\n    as: j\n    out: 1\n  - clock.advance: 100ms\n  - await: j\n").try_run();
}

/// A pool whose sync verb runs a job on a worker started through the clock and joins it; the
/// worker waits 100ms on the clock first.
#[derive(Debug, Report)]
pub struct Pool<W: World = Host> {
    #[report(skip)]
    w: W,
    done: u32,
}
#[sut]
impl<W: World> Pool<W> {
    /// A pool in world `w`, no job done.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w, done: 0 }
    }
    /// Runs one job on a clock worker and join it.
    #[verb]
    pub fn run_job(&mut self) -> u32 {
        let c = self.w.clock();
        join(&self.w, start(&self.w, move || c.sleep_by(c.now() + Duration::from_millis(100))));
        self.done += 1;
        self.done
    }
}

/// The same pool with an async verb too (`Mode = Awaited`), and an async verb that blocks.
#[derive(Debug, Report)]
pub struct AsyncPool<W: World = Host> {
    #[report(skip)]
    w: W,
    done: u32,
}
#[sut]
impl<W: World> AsyncPool<W> {
    /// A pool in world `w`, no job done.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w, done: 0 }
    }
    /// Runs one job on a clock worker and join it (a sync verb).
    #[verb]
    pub fn run_job(&mut self) -> u32 {
        let c = self.w.clock();
        join(&self.w, start(&self.w, move || c.sleep_by(c.now() + Duration::from_millis(100))));
        self.done += 1;
        self.done
    }
    /// Blocks the step's thread on the clock inside an async verb.
    #[verb]
    pub async fn wait_here(&self) -> u32 {
        let c = self.w.clock();
        c.sleep_by(c.now() + Duration::from_millis(100));
        1
    }
}

/// A sync step that joins a worker parked on the clock goes in flight, as a `sleep_by`
/// does: the script's next `clock.advance:` fires the worker's deadline, the worker exits and
/// the step completes. Left without an advance, the end of the script waits for it.
#[test]
#[cfg_attr(
    miri,
    ignore = "the worker stays parked on the clock when the scenario ends: the main thread terminated without waiting for all remaining threads"
)]
fn a_sync_step_joining_its_parked_worker_goes_in_flight() {
    Pool::scenario("world: { clock: { at: 0 } }\nsteps:\n  - run_job:\n    out: 1\n  - clock.advance: 100ms\n").run();
    let o = watch(1000, || {
        format!(
            "{:?}",
            Pool::scenario("world: { clock: { at: 0 } }\nsteps:\n  - run_job:\n    out: 1\n").try_run().map_err(|f| f.to_string())
        )
    });
    assert_eq!(o, Outcome::Hung);
}

/// A blocking wait on the clock inside an async type's step (a sync verb's join of a parked
/// worker, an async verb's `sleep_by`) holds the runner's thread, where the script's next
/// `clock.advance:` can never run: the step waits, and the test runner's timeout ends it. No
/// verdict is given: a step of an async type awaits the clock instead.
#[test]
#[cfg_attr(miri, ignore = "the watched run stays parked on the clock")]
fn a_blocking_wait_inside_an_awaited_types_step_waits() {
    for verb in ["run_job", "wait_here"] {
        let y = format!("world: {{ clock: {{ at: 0 }} }}\nsteps:\n  - {verb}:\n    out: 1\n  - clock.advance: 100ms\n");
        let o = watch(1000, move || format!("{:?}", pollster::block_on(AsyncPool::scenario(&y).try_run()).map_err(|f| f.to_string())));
        assert_eq!(o, Outcome::Hung, "{verb}");
    }
}

#[tokio::test]
async fn await_checks_completion_not_the_value() {
    let f = Venue::scenario("world: { clock: { at: 0 } }\nsteps:\n  - one_hop:\n    as: b\n  - clock.advance: 300ms\n  - await: b\n")
        .try_run()
        .await
        .unwrap_err();
    expect(&f.to_string()).contains_substring("returned 2, and nothing checks it: `await: b` checks that the step completed, not its value; add `out:` to the step or to its `await:`");
    // The output's check written on the `await:`.
    Venue::scenario("world: { clock: { at: 0 } }\nsteps:\n  - one_hop:\n    as: b\n  - clock.advance: 300ms\n  - await: b\n    out: 2\n")
        .run()
        .await;
    let f = Venue::scenario("world: { clock: { at: 0 } }\nsteps:\n  - one_hop:\n    as: b\n  - clock.advance: 300ms\n  - await: b\n    out: 3\n")
        .try_run()
        .await
        .unwrap_err();
    expect(&f.to_string()).contains_substring("steps[2].out: expected 3, got 2");
    let f = Venue::scenario("world: { clock: { at: 0 } }\nsteps:\n  - one_hop:\n    as: b\n    out: 2\n  - clock.advance: 300ms\n  - await: b\n    out: 2\n")
        .try_run()
        .await
        .unwrap_err();
    expect(&f.to_string()).contains_substring("steps[2] `await: b`: steps[0] has its `out:` already; a step's outcome is checked once");
}

#[sim_test]
async fn try_run_in_hands_back_the_report(sim: Sim) {
    let s = Venue::scenario("steps:\n  - one_hop:\n    as: b\n    out: 3\n  - clock.advance: 300ms\n  - await: b\n");
    let start = Venue::in_world(s.world(), NoConfig {});
    let f = s.with_sut(start).try_run_in(&sim).await.unwrap_err();
    expect(&f.to_string()).contains_substring("steps[0].out: expected 3, got 2");
}

/// A thread the clock counts that computes for 1 s before it parks is running all that time:
/// the advance waits for it, and nothing calls it a stall.
#[test]
#[cfg_attr(miri, ignore = "1 s of wall time")]
fn a_counted_thread_computing_through_an_advance_is_waited_for() {
    let clock = SimClock::at_zero();
    let (c, done) = (clock.clone(), Arc::new(AtomicU32::new(0)));
    let d = done.clone();
    let w = clock.spawn(move || {
        busy(1000);
        c.sleep_by(c.now() + Duration::from_secs(1));
        d.store(1, Ordering::Release);
    });
    clock.advance(Duration::from_secs(1));
    expect(&done.load(Ordering::Acquire)).eq(1);
    w.join();
}

struct Count(AtomicUsize);
impl Wake for Count {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::AcqRel);
    }
}

#[test]
#[cfg_attr(miri, ignore = "SystemClock's timer thread outlives the test")]
fn a_dropped_system_sleep_releases_its_waker() {
    let w = Arc::new(Count(AtomicUsize::new(0)));
    let waker = Waker::from(w.clone());
    let mut s = Box::pin(SystemClock.sleep_by_async(SystemClock.now() + Duration::from_secs(3600)));
    assert!(s.as_mut().poll(&mut Context::from_waker(&waker)).is_pending());
    drop(waker);
    expect(&Arc::strong_count(&w)).eq(2);
    drop(s);
    expect(&Arc::strong_count(&w)).eq(1);
}

#[tokio::test]
async fn a_polled_check_on_an_unpaused_tokio_clock_names_the_fix() {
    let clock = TokioClock::new();
    let r = report_async(async {
        expect_eventually(&clock, async || 1).eq(2).within(Duration::from_millis(30)).await;
    })
    .await;
    expect(&r).eq("a polled check on a `TokioClock` advances tokio's paused time, and time is not paused in this test: write `#[tokio::test(start_paused = true)]`, or call `tokio::time::pause()` before the check");
}
