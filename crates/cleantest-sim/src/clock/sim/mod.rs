//! `SimClock`: a clock the test moves, its timers in order, and the step token and idle flag.

mod advance;
pub(crate) mod pace;
pub(crate) mod scheduled;
mod sleepers;
mod timeline;

use core::{fmt, time::Duration};
use std::{
    string::String,
    sync::{
        Arc, Condvar, Mutex, OnceLock,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    vec::Vec,
};

pub use self::sleepers::ClockJoin;
pub(crate) use self::sleepers::{Counted, Joined};
use self::{
    pace::{Pace, RunTime, Wall},
    timeline::{STEP, Shared, Timeline},
};
use super::machine;
use crate::sched::{core::Wait, run};
use worldports::{Clock, Timestamp, WallTime};

/// A clock that moves only when the test moves it ([`SimClock::advance`]); it never reads
/// the wall. Cloneable; every clone shares one timeline, so the SUT's clone and the test's
/// agree.
///
/// ```
/// # extern crate cleantest_sim as cleantest_contract;
/// use core::time::Duration;
///
/// use cleantest_contract::SimClock;
/// use worldports::Clock;
///
/// let clock = SimClock::at("2026-12-04T14:30:00Z");
/// let sut = clock.clone();
/// clock.advance(Duration::from_secs(90));
/// assert_eq!(sut.now().to_string(), "t+90s");
/// assert_eq!(sut.wall_now().to_string(), "2026-12-04T14:31:30.000000000Z");
/// ```
///
/// **Advancing.** `advance(d)` steps through every deadline due in the window in deadline
/// order, sets `now` to exactly
/// that deadline, wakes what waits on it, and lets it run to quiescence before the next
/// deadline: a thread woken from [`Clock::sleep_by`](worldports::Clock::sleep_by) counts as running until it parks on
/// the clock again or exits, and `advance` waits for that. Async tasks woken by a deadline
/// run to quiescence under `cleantest`'s `Sim` executor (`#[cleantest::sim_test]`) or the
/// scenario runner, which poll them; on any other executor a woken task runs whenever that
/// executor gets to it.
///
/// **Ties.** At one deadline, the waits fire in three bands: threads started through
/// [`SimClock::spawn`], in the order they were started; then the waits a
/// scenario step's own poll registered, in the order the steps were sent; then every other
/// wait (a task's timer, a thread that registered by waiting), in the order it was
/// registered. A step whose answer comes through another task's timer is in the third band.
///
/// **Which threads count.** A thread started with [`spawn`](SimClock::spawn) counts from its
/// start; any other thread counts from its first `sleep_by` on this clock, until it
/// exits. Blocking on anything else (a channel, a mutex) is invisible to the clock: in a
/// simulated test, wait on the clock, or check with `expect_eventually(&clock, …)`.
///
/// **Who advances.** The thread that made the clock, a scenario step whose scenario's
/// clock this is, and a `Sim` that owns it; an advance from any other thread panics.
///
/// **A wait that never ends hangs.** The clock never judges whether a wait can end: a
/// `sleep_by`, a [`ClockJoin::join`] or a sleep whose deadline
/// nobody advances to waits, as a wait on a channel or a mutex does. The test runner's
/// timeout ends it: run simulated tests under nextest with the `.config/nextest.toml`
/// cleantest ships, which ends a test's process at 120 s and reports it `TIMEOUT`.
#[derive(Clone)]
pub struct SimClock(Arc<Shared>);

impl fmt::Debug for SimClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SimClock({})", self.now_unobserved())
    }
}

impl Default for SimClock {
    /// [`SimClock::at_zero`].
    fn default() -> Self {
        Self::at_zero()
    }
}

impl SimClock {
    /// Returns a clock at [`Timestamp::ZERO`], whose calendar time there is
    /// `1970-01-01T00:00:00Z`: for a test where only the time between events matters.
    #[must_use]
    pub fn at_zero() -> Self {
        Self::starting(Timestamp::ZERO)
    }
    /// Returns a clock at [`Timestamp::ZERO`] whose calendar time there is an RFC 3339 time:
    /// `SimClock::at("2026-12-04T15:59:00Z")`. The step-free time counts from zero, and
    /// [`SimClock::wall_now`] reads the calendar time, which moves with it.
    ///
    /// # Panics
    ///
    /// When the text is not RFC 3339; a computed start goes through [`SimClock::starting`].
    #[must_use]
    #[track_caller]
    pub fn at(rfc3339: &str) -> Self {
        match WallTime::parse_rfc3339(rfc3339) {
            Ok(wall) => Self::made(Timestamp::ZERO, wall, None),
            Err(e) => panic!("SimClock::at({rfc3339:?}): {e}"),
        }
    }
    /// A clock at [`Timestamp::ZERO`] whose calendar time there is `wall`.
    pub(crate) fn at_wall(wall: WallTime) -> Self {
        Self::made(Timestamp::ZERO, wall, None)
    }
    /// Returns the clock of a scenario whose world declares no clock: at 0, and any advance
    /// panics naming the key that gives it one.
    #[doc(hidden)]
    #[must_use]
    pub fn frozen() -> Self {
        let c = Self::at_zero();
        Self(Arc::new(Shared {
            tl: Mutex::new(Timeline {
                now: Timestamp::ZERO,
                seq: 0,
                timers: Vec::new(),
                running: 0,
                spawned: 0,
                advancing: false,
                pace: Pace::EVEN,
                reached: RunTime::START,
                off: None,
                wall: Wall::new(WallTime::EPOCH),
            }),
            cv: Condvar::new(),
            driver: c.0.driver,
            owned: AtomicBool::new(false),
            frozen: true,
            unadvanced: None,
            machine: false,
            paced: AtomicBool::new(false),
            cards: OnceLock::new(),
        }))
    }
    /// Returns a clock at `t`: for a start computed rather than written (`SimClock::at` reads
    /// a literal).
    #[must_use]
    pub fn starting(t: Timestamp) -> Self {
        Self::made(t, WallTime::EPOCH, None)
    }
    /// Returns the machine's clock as a world's timeline: a [`RealClock`](super::RealClock)'s.
    #[doc(hidden)]
    #[must_use]
    pub fn machine() -> Self {
        let clock = Self::made(Timestamp::from_nanos(machine::now()), machine::wall_at_zero(), None);
        match Arc::try_unwrap(clock.0) {
            Ok(shared) => Self(Arc::new(Shared { machine: true, ..shared })),
            Err(_) => unreachable!("the clock was made here, and has no other handle"),
        }
    }
    /// Whether time is the machine's.
    pub(crate) fn is_machine(&self) -> bool {
        self.0.machine
    }
    /// Tells the run on this clock of a library's own thread that makes a call of its world.
    pub(crate) fn adopt(&self) {
        if self.0.machine {
            run::adopt();
        }
    }
    /// Returns the calendar time this clock had at [`Timestamp::ZERO`]: what
    /// [`SimClock::at`] was given, `1970-01-01T00:00:00Z` otherwise.
    #[must_use]
    pub fn wall_anchor(&self) -> WallTime {
        self.wall_at(Timestamp::ZERO)
    }
    /// Returns the calendar time now: the anchor plus the step-free time since zero. What the
    /// world's `Os::clock_gettime` answers for every wall clock.
    #[must_use]
    pub fn wall_now(&self) -> WallTime {
        self.wall_at(self.now())
    }
    /// The time of day at `t`.
    pub(crate) fn wall_at(&self, t: Timestamp) -> WallTime {
        self.lock().wall.at(t)
    }
    /// Returns a clock at `t` that no advance from outside reaches (a child's, which the
    /// test's advances do not move): a `sleep_by` past its time on the thread that made it,
    /// the one thread that could advance it, would never end, so it panics with `why`.
    pub(crate) fn unadvanced(t: Timestamp, wall: WallTime, why: String) -> Self {
        Self::made(t, wall, Some(why))
    }
    /// Returns whether a wait until `deadline` on this thread could end only by a wake: this is a
    /// child's clock, which no advance from outside reaches, the caller is the one thread that
    /// could advance it, no `Sim` drives it, and `deadline` is past its time.
    pub(crate) fn deadline_never_passes(&self, deadline: Timestamp) -> bool {
        self.0.unadvanced.is_some() && thread::current().id() == self.0.driver && !self.is_owned() && self.lock().now < deadline
    }
    fn made(t: Timestamp, wall: WallTime, unadvanced: Option<String>) -> Self {
        Self(Arc::new(Shared {
            tl: Mutex::new(Timeline {
                now: t,
                seq: 0,
                timers: Vec::new(),
                running: 0,
                spawned: 0,
                advancing: false,
                pace: Pace::EVEN,
                reached: RunTime::START,
                off: None,
                wall: Wall::new(wall),
            }),
            cv: Condvar::new(),
            driver: thread::current().id(),
            owned: AtomicBool::new(false),
            frozen: false,
            unadvanced,
            machine: false,
            paced: AtomicBool::new(false),
            cards: OnceLock::new(),
        }))
    }
    /// Returns whether `other` is a clone of this clock (one timeline).
    #[doc(hidden)]
    #[must_use]
    pub fn same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
    /// Returns the current time on this timeline, as [`Clock::now`](worldports::Clock::now) does:
    /// on a thread of a scheduled run it is a scheduling point and a look at the clock, so a loop
    /// that waits for an instant this way lets the others run and time move.
    #[must_use]
    pub fn now(&self) -> Timestamp {
        Clock::now(self)
    }
    /// Returns the current time, unseen by the run the calling thread is in: for the simulation's
    /// own parts, whose reading of the time is no step of the program's.
    #[doc(hidden)]
    #[must_use]
    pub fn now_unobserved(&self) -> Timestamp {
        self.lock().now
    }
    /// Returns the calendar time as [`now_unobserved`](Self::now_unobserved) reads the clock.
    #[doc(hidden)]
    #[must_use]
    pub fn wall_now_unobserved(&self) -> WallTime {
        self.wall_at(self.now_unobserved())
    }
    /// Moves time forward by `d`: every deadline due by then, in order, each run to
    /// quiescence (see the type's docs).
    ///
    /// # Panics
    /// When a `Sim` drives this clock (advance the `Sim`: `sim.advance(d).await`), when
    /// called from a thread other than the one that made the clock outside a step of a
    /// scenario whose clock this is, when another advance is in progress, or past the last
    /// instant a `Timestamp` holds.
    #[track_caller]
    pub fn advance(&self, d: Duration) {
        if !run::scheduled() {
            self.refuse_if_owned();
        }
        let to = self
            .now_unobserved()
            .checked_add(d)
            .unwrap_or_else(|| panic!("SimClock::advance({d:?}) from {}: past the last instant a `Timestamp` holds", self.now_unobserved()));
        self.advance_to(to);
    }
    /// Moves time forward to `t` (no change when `t` is not later), as [`SimClock::advance`].
    ///
    /// # Panics
    /// When a `Sim` drives this clock, when called from a thread other than the one that
    /// made the clock outside a step of a scenario whose clock this is, or when another
    /// advance of this clock is in progress.
    #[track_caller]
    pub fn advance_to(&self, t: Timestamp) {
        assert!(!self.0.machine, "this world's clock is the machine's, which no test moves: sleep instead (`w.clock().sleep_by(..)`)");
        if run::scheduled() {
            // On a scheduled run the scheduler moves time: the advance waits for its instant,
            // and is woken last there.
            run::block(Wait::Advance, self.run_time(t), "clock.advance");
            return;
        }
        self.refuse_if_owned();
        self.refuse_if_not_driver();
        self.begin_advance();
        while self.fire_next(t) {}
        self.end_advance(t);
    }
    /// Only the thread that made the clock advances it, and a step of a scenario whose
    /// clock this is (a SUT that drives a replay clock it was handed): one place moves a
    /// timeline, so the order of its deadlines is the test's.
    #[track_caller]
    fn refuse_if_not_driver(&self) {
        assert!(
            thread::current().id() == self.0.driver || self.step() != 0,
            "advance a `SimClock` from the thread that made it (the test's), or from a step of the scenario whose clock it is: an advance from another thread would race the test's own advances; send the work to the test's thread, or drive the clock from a scenario (`clock.advance:`) or a `Sim`"
        );
    }
    /// Runs `f` as the poll of step `token` of a scenario whose clock this is: a sleep on
    /// this clock registered inside it is the step's (what the runner reads with
    /// [`SimClock::waits_on`]), and `f` may advance this clock. Not waker identity, which
    /// std promises only on a best-effort basis.
    #[doc(hidden)]
    pub fn in_step<R>(&self, token: u64, f: impl FnOnce() -> R) -> R {
        struct Back((u64, usize));
        impl Drop for Back {
            fn drop(&mut self) {
                STEP.with(|s| s.set(self.0));
            }
        }
        let _back = Back(STEP.with(|s| s.replace((token, Arc::as_ptr(&self.0) as usize))));
        f()
    }
    /// Blocks this thread until `fired` is set (a hooked wait's deadline fired, or a joined
    /// thread finished): where the runner's hook waits when the script can go no further.
    #[doc(hidden)]
    pub fn wait_fired(&self, fired: &AtomicBool) {
        let mut tl = self.lock();
        while !fired.load(Ordering::Acquire) {
            tl = self.wait(tl);
        }
    }
    #[track_caller]
    fn refuse_if_owned(&self) {
        assert!(
            !self.0.frozen,
            "the scenario's world declares no clock, so its clock is frozen at 0; add `world: {{ clock: {{ at: 0 }} }}`"
        );
        assert!(
            !self.0.owned.load(Ordering::Acquire),
            "this clock is a `Sim`'s: advancing it directly would not run the sim's tasks; advance the sim (`sim.advance(d).await`), and poll with `expect_eventually(&sim, async || …).await`"
        );
    }
    /// Marks this clock as driven by a `Sim` (`true`) or free again (`false`).
    #[doc(hidden)]
    pub fn set_owned(&self, owned: bool) {
        self.0.owned.store(owned, Ordering::Release);
    }
    /// Returns whether a `Sim` drives this clock.
    #[doc(hidden)]
    #[must_use]
    pub fn is_owned(&self) -> bool {
        self.0.owned.load(Ordering::Acquire)
    }
    /// Returns the deadlines not yet fired, earliest first.
    #[must_use]
    pub fn pending(&self) -> Vec<Timestamp> {
        let mut v: Vec<_> = self.lock().timers.iter().map(|t| (t.at, t.seq)).collect();
        v.sort_unstable();
        v.into_iter().map(|(t, _)| t).collect()
    }
}
