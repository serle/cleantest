//! Steps in flight at the edges: a blocking probe on a `Sim`'s clock is refused, naming the
//! awaited form, which sees the task; a thread started through `Spawn` counts before its
//! first wait; a relation and an invariant are checked when a step completes; a step waiting on
//! a sim task (not on the clock) is awaited; a step whose timer has another waker still goes in
//! flight; and a sync step that joins its worker off the clock is never judged.

use std::{
    cell::{Cell, RefCell},
    future::poll_fn,
    pin::Pin,
    rc::Rc,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicU32, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
    thread,
    time::Duration,
};

use cleantest::{invariants, prelude::*, sim_test, sut};
use cleantest_contract::{Detail, Sink};
use serde::Deserialize;
use tokio::time::timeout;
use worldports::{World, prelude::*};
use worldports_host::Host;

use crate::support::{NoConfig, caught, report_async};

#[sim_test]
async fn a_blocking_probe_on_the_sims_clock_is_refused(sim: Sim) {
    let flag = Rc::new(Cell::new(false));
    let (c, f) = (sim.clock(), flag.clone());
    let _task = sim.spawn(async move {
        c.sleep_by_async(c.now() + Duration::from_millis(500)).await;
        f.set(true);
    });
    sim.advance(Duration::ZERO).await;
    let msg = caught(|| {
        expect_consistently(&sim.clock(), || flag.get()).eq(false).during(Duration::from_secs(1));
    });
    expect(&msg).contains_substring("this clock is a `Sim`'s: advancing it directly would not run the sim's tasks");
}

#[sim_test]
async fn the_awaited_probe_on_the_sim_sees_the_task(sim: Sim) {
    let flag = Rc::new(Cell::new(false));
    let (c, f) = (sim.clock(), flag.clone());
    let _task = sim.spawn(async move {
        c.sleep_by_async(c.now() + Duration::from_millis(500)).await;
        f.set(true);
    });
    sim.advance(Duration::ZERO).await;
    expect_eventually(&sim, async || flag.get()).eq(true).within(Duration::from_secs(1)).await;
    expect(&sim.clock().now().to_string()).eq("t+0.5s");
}

#[test]
#[cfg_attr(miri, ignore = "the worker waits forever, and Miri refuses a thread left parked at exit")]
fn a_thread_started_through_the_clock_is_waited_for() {
    let clock = SimClock::at_zero();
    let ticks = Arc::new(AtomicU32::new(0));
    let (c, t) = (clock.clone(), ticks.clone());
    let _worker = clock.spawn(move || {
        thread::sleep(Duration::from_millis(20));
        loop {
            c.sleep_by(c.now() + Duration::from_secs(1));
            t.fetch_add(1, Ordering::AcqRel);
        }
    });
    clock.advance(Duration::from_secs(1));
    expect(&ticks.load(Ordering::Acquire)).eq(1);
    expect(&clock.pending().iter().map(ToString::to_string).collect::<Vec<_>>()).eq(vec!["t+2s"]);
}

/// An account whose async verbs share it.
#[derive(Debug)]
pub struct Account<W: World = Host> {
    w: W,
    balance: Rc<Cell<i64>>,
}

impl<W: World> Report for Account<W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("balance", &self.balance.get());
        });
    }
}

invariants!(impl<W: World> Account<W>: non_negative);

/// The balance never goes below zero.
fn non_negative<W: World>(a: &Account<W>, why: Detail<'_>) -> bool {
    let b = a.balance.get();
    if b < 0 {
        write!(why, "balance {b}");
    }
    b >= 0
}

#[sut(world = w)]
impl<W: World> Account<W> {
    /// An account in world `w`, its balance 0.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w, balance: Rc::default() }
    }
    /// Spends `n` after 100ms.
    #[verb]
    pub async fn spend(&self, n: i64) {
        let c = self.w.clock();
        c.sleep_by_async(c.now() + Duration::from_millis(100)).await;
        self.balance.set(self.balance.get() - n);
    }
    /// Refunds `n` after 200ms.
    #[verb]
    pub async fn refund(&self, n: i64) {
        let c = self.w.clock();
        c.sleep_by_async(c.now() + Duration::from_millis(200)).await;
        self.balance.set(self.balance.get() + n);
    }
}

const RACE: &str = "world: { clock: { at: 0 } }
steps:
  - spend: 5
    as: s
  - refund: 5
    as: r
  - clock.advance: 300ms
  - await: s
  - await: r
expect: { balance: 0 }
";

#[tokio::test]
async fn a_relation_is_checked_at_completion() {
    let r = Account::scenario(&format!("{RACE}relations: {{ balance: {{ $ge: 0 }} }}\n")).try_run().await;
    let msg = r.err().map(|f| f.to_string()).unwrap_or_else(|| "<passed>".into());
    expect(&msg).contains_substring("at steps[0] `spend` (completed at t+0.1s) (relation): balance: expected >= 0, got -5");
}

#[tokio::test]
async fn an_invariant_is_checked_at_completion() {
    let r = Account::scenario(&format!("{RACE}invariants: [non_negative]\n")).try_run().await;
    let msg = r.err().map(|f| f.to_string()).unwrap_or_else(|| "<passed>".into());
    expect(&msg).contains_substring("at steps[0] `spend` (completed at t+0.1s): invariant non_negative broke: balance -5");
}

/// Letters a sim task posts.
#[derive(Debug, Default)]
pub struct Mailbox {
    letters: RefCell<Vec<u32>>,
    waker: RefCell<Option<Waker>>,
}
impl Mailbox {
    fn post(&self, n: u32) {
        self.letters.borrow_mut().push(n);
        if let Some(w) = self.waker.borrow_mut().take() {
            w.wake();
        }
    }
    async fn take(&self, want: usize) -> u32 {
        poll_fn(|cx| {
            if self.letters.borrow().len() >= want {
                Poll::Ready(self.letters.borrow().iter().sum())
            } else {
                *self.waker.borrow_mut() = Some(cx.waker().clone());
                Poll::Pending
            }
        })
        .await
    }
}

/// A SUT whose verb reads two letters (no clock wait).
#[derive(Debug)]
pub struct Reader<W: World = Host> {
    w: W,
    mail: Rc<Mailbox>,
    read: u32,
}
impl<W: World> Report for Reader<W> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("read", &self.read);
        });
    }
}
#[sut(world = w)]
impl<W: World> Reader<W> {
    /// A reader in world `w` with an empty mailbox.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w, mail: Rc::default(), read: 0 }
    }
    /// Returns the sum of the first two letters.
    #[verb]
    pub async fn read_two(&self) -> u32 {
        self.mail.take(2).await
    }
}

struct YieldOnce(bool);
impl Future for YieldOnce {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

#[sim_test]
async fn a_step_waiting_on_a_task_is_awaited(sim: Sim) {
    let mail = Rc::new(Mailbox::default());
    let m = mail.clone();
    let _task = sim.spawn(async move {
        m.post(1);
        YieldOnce(false).await;
        m.post(2);
    });
    let s = Reader::scenario("steps:\n  - read_two:\n    out: 3\n");
    let start = Reader { w: s.world(), mail, read: 0 };
    let msg = report_async(s.with_sut(start).run_in(&sim)).await;
    expect(&msg).eq("<passed>");
}

struct OwnWaker<F> {
    inner: Pin<Box<F>>,
}
struct Fwd(Mutex<Option<Waker>>);
impl Wake for Fwd {
    fn wake(self: Arc<Self>) {
        if let Some(w) = self.0.lock().unwrap_or_else(PoisonError::into_inner).take() {
            w.wake();
        }
    }
}
impl<F: Future> Future for OwnWaker<F> {
    type Output = F::Output;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        let w = Waker::from(Arc::new(Fwd(Mutex::new(Some(cx.waker().clone())))));
        self.inner.as_mut().poll(&mut Context::from_waker(&w))
    }
}

/// A venue whose verb awaits through a combinator with its own wakers.
#[derive(Debug, Report)]
pub struct Pooled<W: World = Host> {
    #[report(skip)]
    w: W,
    acks: u32,
}
#[sut]
impl<W: World> Pooled<W> {
    /// A venue in world `w`, no acks yet.
    pub fn in_world(w: W, _cfg: NoConfig) -> Self {
        Self { w, acks: 0 }
    }
    /// Makes one round trip of 250ms, awaited through the pool.
    #[verb]
    pub async fn send(&self) -> u32 {
        let c = self.w.clock();
        OwnWaker {
            inner: Box::pin(async move { c.sleep_by_async(c.now() + Duration::from_millis(250)).await }),
        }
        .await;
        1
    }
}

#[tokio::test]
async fn a_step_whose_timer_has_another_waker_goes_in_flight() {
    let run = Pooled::scenario("world: { clock: { at: 0 } }\nsteps:\n  - send:\n    as: s\n    out: 1\n  - clock.advance: 250ms\n  - await: s\n").run();
    let msg = report_async(timeout(Duration::from_secs(10), run)).await;
    expect(&msg).eq("<passed>");
}

/// A SUT whose sync verb joins a worker that waits on the clock.
#[derive(Debug, Report)]
pub struct Batch<W: World = Host> {
    #[report(skip)]
    w: W,
    done: u32,
}

/// A batch's configuration: the jobs already done.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BatchConfig {
    done: u32,
}

#[sut]
impl<W: World> Batch<W> {
    /// A batch in world `w` that has done `cfg.done` jobs.
    pub fn in_world(w: W, cfg: BatchConfig) -> Self {
        Self { w, done: cfg.done }
    }
    /// Runs one job on a worker thread that waits 100ms on the clock; the jobs done.
    #[verb]
    pub fn run_job(&mut self) -> u32 {
        let c = self.w.clock();
        thread::scope(|s| {
            s.spawn(move || c.sleep_by(c.now() + Duration::from_millis(100)));
        });
        self.done += 1;
        self.done
    }
}

/// The step joins a worker through `thread::scope`, a join the clock cannot see: never
/// judged, and nextest's `slow-timeout` ends the hang. (The same job joined through
/// `Spawn` goes in flight, and the script's advance ends it:
/// `slow_waits::a_sync_step_joining_its_parked_worker_goes_in_flight`.)
#[test]
#[ignore = "off the clock: hangs until nextest's slow-timeout ends it"]
fn off_clock_a_sync_step_waiting_on_a_scoped_worker() {
    let _ = Batch::scenario("world: { clock: { at: 0 } }\nsut: { done: 0 }\nsteps:\n  - run_job:\n    as: j\n    out: 1\n  - clock.advance: 100ms\n  - await: j\n").try_run();
}
