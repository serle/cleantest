//! Time a test controls. A test never waits on the wall: time moves only when
//! the test moves it.
//!
//! - [`SimClock`] (from `cleantest-contract`): a [`Clock`] the test advances by hand; clones
//!   share one timeline; threads that wait on it are counted, so an advance waits for them.
//! - [`Sim`]: the executor of `#[cleantest::sim_test]`, single-threaded and driven by a
//!   `SimClock`: `sim.advance(d).await` fires the timers due, in order, and runs every task
//!   they wake until none is ready.
//! - [`TokioClock`] (from `cleantest-contract`, feature `tokio`): tokio's clock, whose paused
//!   time a test advances with `tokio::time::advance`. Not strictly test-driven: see its docs.
//!
//! The polled checks (`expect_eventually(&clock, ..)`) take any [`Drive`]: a `SimClock`, a
//! `Sim`, or a `TokioClock`.

#[cfg(feature = "tokio")]
use core::pin::pin;
use core::{
    cell::{Cell, OnceCell, RefCell},
    fmt,
    future::poll_fn,
    mem,
    pin::Pin,
    task::{Context, Poll, Waker},
    time::Duration,
};
use std::{
    collections::VecDeque,
    panic,
    rc::Rc,
    sync::{Arc, Condvar, Mutex, PoisonError},
    task::Wake,
};

pub(crate) use cleantest_contract::SimClock;
use cleantest_contract::{__private, __private::RunnerWorld, SimWorld};
#[cfg(feature = "tokio")]
use tokio::time;
pub(crate) use worldports::{Clock, Timestamp};
use worldports::{WallTime, World};
#[cfg(feature = "tokio")]
use worldports_host::TokioClock;

use crate::{error::Error, kernel::require_kernel, support::test_or_thread, value::show_duration};

/// A task started by [`Sim::spawn`], as a future of its output: `q.await` gives the value the
/// task returned. Dropping it detaches the task, which still runs.
#[must_use = "a dropped SimTask detaches its task"]
pub struct SimTask<T> {
    slot: Rc<RefCell<Slot<T>>>,
}
struct Slot<T> {
    value: Option<T>,
    waker: Option<Waker>,
}
impl<T> Future for SimTask<T> {
    type Output = T;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        let mut s = self.slot.borrow_mut();
        match s.value.take() {
            Some(v) => Poll::Ready(v),
            None => {
                s.waker = Some(cx.waker().clone());
                Poll::Pending
            }
        }
    }
}
impl<T> fmt::Debug for SimTask<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.slot.borrow().value.is_some() { "SimTask(done)" } else { "SimTask(running)" })
    }
}

type Task = Pin<Box<dyn Future<Output = ()>>>;

/// The ids of the tasks woken, and the condvar a `Sim` parks on when no task is ready: a task
/// woken from another thread (a channel, tokio's blocking pool) is pushed here under the lock,
/// so the park never misses it.
struct Ready(Mutex<VecDeque<usize>>, Condvar);

struct TaskWaker {
    id: usize,
    ready: Arc<Ready>,
}
impl Wake for TaskWaker {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }
    fn wake_by_ref(self: &Arc<Self>) {
        let mut q = self.ready.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !q.contains(&self.id) {
            q.push_back(self.id);
        }
        self.ready.1.notify_all();
        drop(q);
        // On a scheduled run the executor idles in the scheduler, which looks again.
        __private::executor_woken();
    }
}

struct Advance {
    to: Timestamp,
    waker: Waker,
    done: Rc<RefCell<bool>>,
}

struct Exec {
    tasks: Vec<Option<Task>>,
    /// One waker per task, for the task's life.
    wakers: Vec<Arc<TaskWaker>>,
    ready: Arc<Ready>,
    advance: Option<Advance>,
    /// What waits for the sim to be quiescent (`idle`): its flag, set at quiescence, and waker.
    idle: Vec<(Rc<Cell<bool>>, Waker)>,
    /// The executor runs on a scheduled run's thread: it idles in the scheduler, and time is
    /// the scheduler's.
    scheduled: bool,
}

thread_local! {
    /// The `Sim` running on this thread: a scenario made inside it takes its clock, and a polled
    /// check on its clock advances it.
    static CURRENT: RefCell<Option<Sim>> = const { RefCell::new(None) };
}

impl Sim {
    /// The `Sim` running on this thread whose clock is `clock`.
    pub(crate) fn current_for(clock: &SimClock) -> Option<Self> {
        CURRENT.with(|c| c.borrow().as_ref().filter(|s| s.clock.same(clock)).cloned())
    }
    /// The `Sim` running on this thread.
    pub(crate) fn current() -> Option<Self> {
        CURRENT.with(|c| c.borrow().clone())
    }
}

/// The executor of `#[cleantest::sim_test]`: one thread, its time a [`SimClock`]. Time moves
/// only at `sim.advance(d).await`. Cloneable handle.
#[derive(Clone)]
pub struct Sim {
    clock: SimClock,
    exec: Rc<RefCell<Exec>>,
    world: Rc<OnceCell<SimWorld>>,
}

impl fmt::Debug for Sim {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Sim({})", self.clock.now_unobserved())
    }
}

impl Sim {
    /// Returns the sim's clock, for a SUT that reads time: every clone shares the one timeline.
    #[must_use]
    pub fn clock(&self) -> SimClock {
        self.clock.clone()
    }
    /// Returns the test's world on the sim's clock, built at the first call and cloned after.
    ///
    /// It is for a SUT built in code (`Desk::in_world(sim.world(), cfg)`). Its parts are
    /// declared by nothing, as [`SimWorld::new`](cleantest_contract::SimWorld::new)'s; a world
    /// with files or variables is a scenario's `s.world()`, also on this clock.
    ///
    /// # Panics
    ///
    /// When the world cannot be built (its directory under `/dev/shm/cleantest/`).
    #[must_use]
    pub fn world(&self) -> SimWorld {
        self.world
            .get_or_init(|| SimWorld::build(Default::default(), self.clock.clone(), __private::test_id(&test_or_thread(), None)).unwrap_or_else(|e| panic!("sim.world(): {e}")))
            .clone()
    }
    /// Moves the sim's clock to `at` before anything waits on it: a scenario's declared
    /// `world.clock` read by a start built in code (`in_world(s.world(), ..)`) before the run.
    pub(crate) fn position(&self, at: WallTime) -> Result<(), Error> {
        let now = self.clock.wall_now_unobserved();
        if at == now {
            return Ok(());
        }
        if at < now {
            return Err(Error::Clock(format!(
                "world.clock: at: {at} is earlier than the sim's clock ({now}); a scenario's clock never runs backwards"
            )));
        }
        if !self.clock.pending().is_empty() || self.exec.borrow().tasks.iter().any(Option::is_some) {
            return Err(Error::Clock(format!(
                "world.clock: at: {at}, but the sim's clock is at {now} with work waiting on it; start the sim there (`#[cleantest::sim_test(at = \"{at}\")]`)"
            )));
        }
        self.clock.set_owned(false);
        self.clock.advance_to(self.clock.now_unobserved() + at.saturating_since(now));
        self.clock.set_owned(true);
        Ok(())
    }
    /// Starts a task. It runs when the test next yields (an `.await` that is not ready, such as
    /// `sim.advance(..)`), and runs between timers on every advance. The returned [`SimTask`]
    /// is a future of the task's output; dropping it detaches the task, which still runs. A task
    /// that panics fails the test where it panics.
    pub fn spawn<F: Future + 'static>(&self, fut: F) -> SimTask<F::Output>
    where
        F::Output: 'static,
    {
        let slot: Rc<RefCell<Slot<F::Output>>> = Rc::new(RefCell::new(Slot { value: None, waker: None }));
        let fill = slot.clone();
        self.start(async move {
            let v = fut.await;
            let waker = {
                let mut s = fill.borrow_mut();
                s.value = Some(v);
                s.waker.take()
            };
            if let Some(w) = waker {
                w.wake();
            }
        });
        SimTask { slot }
    }
    fn start(&self, fut: impl Future<Output = ()> + 'static) {
        let mut ex = self.exec.borrow_mut();
        let id = ex.tasks.len();
        ex.tasks.push(Some(Box::pin(fut)));
        let ready = ex.ready.clone();
        ex.wakers.push(Arc::new(TaskWaker { id, ready }));
        ex.ready.0.lock().unwrap_or_else(PoisonError::into_inner).push_back(id);
    }
    /// Moves time forward by `d`: fires the timers due by then one at a time, in deadline order,
    /// running every task each wakes until none is ready, then stops at `now + d` and runs until
    /// quiescent again. When it returns, everything due by the new time has run.
    ///
    /// The target is `now + d` when the future is first polled, so two advances awaited one
    /// after the other move time by their sum.
    ///
    /// # Panics
    ///
    /// When the target time is past what a [`Timestamp`] holds, or when another
    /// advance of the same `Sim` is in progress.
    pub fn advance(&self, d: Duration) -> impl Future<Output = ()> + use<> {
        AdvanceFut { sim: self.clone(), by: d, done: None }
    }
    /// Returns a future that ends once the sim reaches quiescence (no task ready, no counted
    /// thread running) after its first poll.
    ///
    /// The scenario runner uses it to see a step wait on the clock.
    #[doc(hidden)]
    pub fn idle(&self) -> impl Future<Output = ()> + use<> {
        let exec = self.exec.clone();
        let flag: Rc<Cell<bool>> = Rc::new(Cell::new(false));
        let mut registered = false;
        poll_fn(move |cx| {
            if flag.get() {
                return Poll::Ready(());
            }
            if !registered {
                registered = true;
                exec.borrow_mut().idle.push((flag.clone(), cx.waker().clone()));
            }
            Poll::Pending
        })
    }
    /// Runs `main` (the test body) to its end on a fresh `Sim` at `start`. A run whose tasks
    /// wait for something that never comes waits: the `Sim` never judges whether a wait can
    /// end, and the test runner's timeout ends it (cleantest's shipped `.config/nextest.toml`).
    ///
    /// # Panics
    ///
    /// When the kernel is older than Linux 7.0, or when `main` or a task it spawned panics: the
    /// test fails there.
    #[doc(hidden)]
    pub fn run<F: Future<Output = ()> + 'static>(start: SimClock, main: impl FnOnce(Self) -> F) {
        Self::run_on(start, None, false, main);
        // The epilogue: every task and handle of the run is gone, so a scenario end parked on
        // this thread runs now, and fails this test if its world is still held.
        SimWorld::settle_parked();
    }
    /// Runs `main` to its end on a `Sim` over `w`'s clock, whose [`Sim::world`] is `w`: an async
    /// body inside a scheduled run's steps, or beside a world built in code.
    ///
    /// On a scheduled run (`each_seed`), the executor is the calling thread's: when no task is
    /// ready it waits in the scheduler, until a world thread wakes a task, a task's timer
    /// comes, or `sim.advance(..)`'s target does; tasks still pending when `main` ends are
    /// dropped before this returns.
    ///
    /// ```
    /// use cleantest::{Sim, prelude::*};
    /// use core::time::Duration;
    /// use worldports::prelude::*;
    ///
    /// Scenario::from_yaml("world: { threads: { seeds: 10 } }").each_seed(|s| {
    ///     let w = s.world();
    ///     Sim::run_in(&w, async |sim| {
    ///         let started = sim.clock().now();
    ///         sim.advance(Duration::from_secs(2)).await;
    ///         expect(&(sim.clock().now() - started)).eq(Duration::from_secs(2));
    ///     });
    /// });
    /// ```
    ///
    /// # Panics
    ///
    /// When `main` or a task it spawned panics: the test fails there.
    pub fn run_in<F: Future<Output = ()> + 'static>(w: &SimWorld, main: impl FnOnce(Self) -> F) {
        let scheduled = __private::on_scheduled_run();
        Self::run_on(w.clock(), Some(w.clone()), scheduled, main);
        if !scheduled {
            SimWorld::settle_parked();
        }
    }
    fn run_on<F: Future<Output = ()> + 'static>(start: SimClock, world: Option<SimWorld>, scheduled: bool, main: impl FnOnce(Self) -> F) {
        require_kernel();
        let ready = Arc::new(Ready(Mutex::new(VecDeque::new()), Condvar::new()));
        let sim = Self {
            clock: start,
            exec: Rc::new(RefCell::new(Exec {
                tasks: vec![],
                wakers: vec![],
                ready: ready.clone(),
                advance: None,
                idle: vec![],
                scheduled,
            })),
            world: Rc::new(world.map_or_else(OnceCell::new, OnceCell::from)),
        };
        // The sim drives its clock: a direct advance would not run the tasks (refused).
        sim.clock.set_owned(true);
        struct Leave(Option<Sim>, SimClock);
        impl Drop for Leave {
            fn drop(&mut self) {
                let prev = self.0.take();
                CURRENT.with(|c| *c.borrow_mut() = prev);
                self.1.set_owned(false);
                SimWorld::set_in_sim(false);
            }
        }
        let _leave = Leave(CURRENT.with(|c| c.borrow_mut().replace(sim.clone())), sim.clock.clone());
        SimWorld::set_in_sim(true);
        let main_done = Rc::new(RefCell::new(false));
        {
            let d = main_done.clone();
            let body = main(sim.clone());
            sim.start(async move {
                body.await;
                *d.borrow_mut() = true;
            });
        }
        loop {
            // Run every ready task until none is.
            loop {
                let next = ready.0.lock().unwrap_or_else(PoisonError::into_inner).pop_front();
                let Some(id) = next else { break };
                let task = sim.exec.borrow_mut().tasks[id].take();
                let Some(mut task) = task else { continue };
                let waker = Waker::from(sim.exec.borrow().wakers[id].clone());
                match task.as_mut().poll(&mut Context::from_waker(&waker)) {
                    Poll::Ready(()) => {}
                    Poll::Pending => sim.exec.borrow_mut().tasks[id] = Some(task),
                }
                if *main_done.borrow() {
                    return;
                }
            }
            if scheduled {
                sim.idle_scheduled(&ready);
                continue;
            }
            // Quiescent: first what waits for quiescence, then an advance in progress moves to
            // its next timer, or ends.
            // Quiescent only when counted threads are parked too: one may still wake a task.
            if sim.clock.quiesce() {
                continue;
            }
            let idle = mem::take(&mut sim.exec.borrow_mut().idle);
            if !idle.is_empty() {
                for (flag, w) in idle {
                    flag.set(true);
                    w.wake();
                }
                continue;
            }
            let adv = sim.exec.borrow_mut().advance.take();
            match adv {
                Some(a) => {
                    if !sim.clock.fire_next(a.to) {
                        sim.clock.end_advance(a.to);
                        *a.done.borrow_mut() = true;
                        a.waker.wake_by_ref();
                    } else {
                        sim.exec.borrow_mut().advance = Some(a);
                    }
                }
                None => {
                    // Threads that count on the clock may still wake a task: wait for them.
                    if sim.clock.quiesce() {
                        continue;
                    }
                    // Nothing is ready and nothing is advancing: park until a task is woken
                    // (by another thread, a channel, a pool). A wait nothing ends hangs here,
                    // and the test runner's timeout ends it.
                    let mut q = ready.0.lock().unwrap_or_else(PoisonError::into_inner);
                    while q.is_empty() {
                        q = ready.1.wait(q).unwrap_or_else(PoisonError::into_inner);
                    }
                }
            }
        }
    }
}

impl Sim {
    /// No task is ready on a scheduled run: what waits for quiescence is let go, an advance
    /// that has reached its target ends, and otherwise the executor waits in the scheduler
    /// until a task is woken or the advance's target comes. A task's timer is the run's event:
    /// the scheduler fires it, and its waker makes the task ready.
    fn idle_scheduled(&self, ready: &Ready) {
        let idle = mem::take(&mut self.exec.borrow_mut().idle);
        if !idle.is_empty() {
            for (flag, w) in idle {
                flag.set(true);
                w.wake();
            }
            return;
        }
        let advance = self.exec.borrow_mut().advance.take();
        let until = match advance {
            Some(a) if self.clock.now_unobserved() >= a.to => {
                *a.done.borrow_mut() = true;
                a.waker.wake_by_ref();
                return;
            }
            Some(a) => {
                let to = a.to;
                self.exec.borrow_mut().advance = Some(a);
                to
            }
            None => Timestamp::MAX,
        };
        let woken = || !ready.0.lock().unwrap_or_else(PoisonError::into_inner).is_empty();
        __private::executor_idle(&self.clock, until, &woken);
    }
}

struct AdvanceFut {
    sim: Sim,
    by: Duration,
    done: Option<Rc<RefCell<bool>>>,
}

impl Future for AdvanceFut {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if let Some(d) = &self.done {
            return if *d.borrow() { Poll::Ready(()) } else { Poll::Pending };
        }
        let done = Rc::new(RefCell::new(false));
        let now = self.sim.clock.now_unobserved();
        let Some(to) = now.checked_add(self.by) else {
            panic!("sim.advance({}) from {now}: past the last time a `Timestamp` holds", show_duration(self.by));
        };
        let mut ex = self.sim.exec.borrow_mut();
        assert!(ex.advance.is_none(), "two `sim.advance(..)` at once: advance from one task");
        if !ex.scheduled {
            self.sim.clock.begin_advance();
        }
        ex.advance = Some(Advance {
            to,
            waker: cx.waker().clone(),
            done: done.clone(),
        });
        drop(ex);
        self.done = Some(done);
        Poll::Pending
    }
}

/// What a polled check (`expect_eventually(&d, ..)`, `expect_consistently(&d, ..)`) reads the
/// time from and advances between samples: a [`SimClock`], a [`Sim`] or a `TokioClock` (feature `tokio`).
/// Sealed.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a clock a polled check can move",
    label = "a polled check advances this between samples",
    note = "poll the test's `SimClock`, a `Sim` (in `#[sim_test]`) or a `TokioClock` under paused time; a polled check never waits on the wall"
)]
pub trait Drive: sealed::Sealed {
    /// Returns the clock's current time.
    fn now(&self) -> Timestamp;
    /// Advances the clock by `d` at once, for a blocking probe (called on a [`SyncDrive`] only).
    #[doc(hidden)]
    fn advance_now(&self, d: Duration);
    /// Advances the clock by `d`, for an async probe: on a `Sim`, its tasks run on the way.
    #[doc(hidden)]
    fn advance_async(&self, d: Duration) -> impl Future<Output = ()> + '_;
}

/// A [`Drive`] a blocking probe (`|| …`) can advance at once, without awaiting: a
/// [`SimClock`] that no `Sim` drives. A `Sim` runs its tasks and tokio's time is a runtime's,
/// so both take an async probe. Sealed.
pub trait SyncDrive: Drive {}

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::SimClock {}
    impl Sealed for super::Sim {}
    #[cfg(feature = "tokio")]
    impl Sealed for super::TokioClock {}
}

impl Drive for SimClock {
    fn now(&self) -> Timestamp {
        Clock::now(self)
    }
    /// Refused (a panic naming the fix) when a `Sim` drives this clock.
    fn advance_now(&self, d: Duration) {
        self.advance(d);
    }
    /// On a `Sim`'s clock, advances the `Sim` (its tasks run between samples).
    async fn advance_async(&self, d: Duration) {
        match Sim::current_for(self) {
            Some(sim) => sim.advance(d).await,
            None => self.advance(d),
        }
    }
}
impl SyncDrive for SimClock {}

impl Drive for Sim {
    fn now(&self) -> Timestamp {
        Clock::now(&self.clock)
    }
    fn advance_now(&self, _: Duration) {
        unreachable!("a blocking probe needs a SyncDrive")
    }
    fn advance_async(&self, d: Duration) -> impl Future<Output = ()> + '_ {
        self.advance(d)
    }
}

#[cfg(feature = "tokio")]
impl Drive for TokioClock {
    fn now(&self) -> Timestamp {
        Clock::now(self)
    }
    fn advance_now(&self, _: Duration) {
        unreachable!("a blocking probe needs a SyncDrive")
    }
    /// Tokio's paused time: outside it, tokio's own panic ("time is not frozen") is restated
    /// with the fix.
    async fn advance_async(&self, d: Duration) {
        let mut f = pin!(time::advance(d));
        poll_fn(move |cx| match panic::catch_unwind(panic::AssertUnwindSafe(|| f.as_mut().poll(cx))) {
            Ok(p) => p,
            Err(_) => panic!(
                "a polled check on a `TokioClock` advances tokio's paused time, and time is not paused in this test: write `#[tokio::test(start_paused = true)]`, or call `tokio::time::pause()` before the check"
            ),
        })
        .await;
    }
}

#[cfg(test)]
mod tests;
