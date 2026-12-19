//! A machine's own time beside the time of the run it is in: a clock that runs fast or slow, and
//! that counts from its machine's boot.
//!
//! ```text
//!   the run's time    0 ──────────── 100,000,000 ns ───▶   orders every event; no program reads it
//!   200 ppm fast      0 ──────────── 100,020,000 ──────▶   what `now()` answers
//!
//!   here(t)   the machine's time when the run is at t        rounded down
//!   there(m)  the first instant of the run when it is m      rounded up
//! ```
//!
//! So `here(there(m)) >= m`: when the run reaches the instant of a deadline, the machine's clock
//! has reached the deadline. Rounded the other way a wait would end before its deadline, and a
//! part asked to do what is due at `there(m)` would find nothing due, for ever.

use core::{mem, sync::atomic::Ordering, time::Duration};
use std::{boxed::Box, vec::Vec};

use worldports::{Timestamp, WallTime};

use super::SimClock;
use crate::sched::{
    core::{Events, Shown},
    place::{Fired, MachineId},
};

/// The rate of a clock that keeps the run's time: nanoseconds of its own in a second of the run.
const LEVEL: u64 = 1_000_000_000;

/// An instant of a run's own time, which its scheduler counts in. A clock makes one from an instant
/// of its machine's ([`SimClock::run_time`]); a thread that is on no machine counts in the run's.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct RunTime(u64);

impl RunTime {
    /// The instant no run reaches.
    pub(crate) const NEVER: Self = Self(u64::MAX);

    /// The instant every run of simulated time starts at.
    pub(crate) const START: Self = Self(0);

    /// The instant `nanos` after the run began.
    pub(crate) const fn at(nanos: u64) -> Self {
        Self(nanos)
    }

    pub(crate) const fn as_nanos(self) -> u64 {
        self.0
    }
}

/// How a machine's clock runs beside the run's time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Pace {
    /// Nanoseconds of the machine's in a second of the run.
    rate: u64,
    /// The run's instant at which the machine's time was 0.
    boot: u64,
}

impl Pace {
    /// The pace of a machine alone, whose time is the run's.
    pub(super) const EVEN: Self = Self { rate: LEVEL, boot: 0 };

    /// A clock `drift` parts in a billion fast, or slow when negative, from a boot at `boot`.
    pub(super) fn new(drift: i32, boot: u64) -> Self {
        Self {
            rate: LEVEL.saturating_add_signed(drift.into()),
            boot,
        }
    }
    /// The machine's time when the run is at `t`.
    pub(super) fn here(self, t: u64) -> Timestamp {
        Timestamp::from_nanos(self.counted(t.saturating_sub(self.boot)))
    }
    /// The first instant of the run at which the machine's time is `m`.
    fn there(self, m: Timestamp) -> RunTime {
        if m == Timestamp::MAX {
            return RunTime::NEVER;
        }
        let since = (u128::from(m.as_nanos()) * u128::from(LEVEL)).div_ceil(self.rate.into());
        let at = u64::try_from(since).ok().and_then(|since| self.boot.checked_add(since));
        at.map_or(RunTime::NEVER, RunTime)
    }
    /// The machine's first time whose instant is `t` or later.
    fn passed(self, t: u64) -> Timestamp {
        let counted = (u128::from(t.saturating_sub(self.boot)) * u128::from(self.rate)).div_ceil(LEVEL.into());
        u64::try_from(counted).map_or(Timestamp::MAX, Timestamp::from_nanos)
    }
    /// What the clock would have counted from the run's start to the machine's boot.
    pub(super) fn before_boot(self) -> Duration {
        Duration::from_nanos(self.counted(self.boot))
    }
    fn counted(self, nanos: u64) -> u64 {
        let counted = u128::from(nanos) * u128::from(self.rate) / u128::from(LEVEL);
        u64::try_from(counted).unwrap_or(u64::MAX)
    }
}

/// A step of a machine's calendar time, as a time server makes one. No wait feels it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WallStep {
    /// Forward.
    Ahead(Duration),
    /// Back.
    Back(Duration),
}

impl Default for WallStep {
    /// No step.
    fn default() -> Self {
        Self::Ahead(Duration::ZERO)
    }
}

impl WallStep {
    pub(crate) fn applied(self, to: WallTime) -> WallTime {
        match self {
            Self::Ahead(d) => to + d,
            Self::Back(d) => to - d,
        }
    }
}

/// How the clock of a machine without power stood.
#[must_use = "a boot that fails puts it back"]
pub(crate) struct Stood {
    now: Timestamp,
    reached: RunTime,
    off: Option<RunTime>,
    boot: u64,
    before: Duration,
}

/// A machine's calendar time.
pub(super) struct Wall {
    /// What it is when the machine's clock has counted nothing since the run began.
    start: WallTime,
    /// What the clock counted before the machine's boot.
    before: Duration,
    /// Each step, and how much the clock had counted since the run began when it came.
    steps: Vec<(Duration, WallStep)>,
}

impl Wall {
    pub(super) const fn new(start: WallTime) -> Self {
        Self {
            start,
            before: Duration::ZERO,
            steps: Vec::new(),
        }
    }
    /// The calendar time when the machine's is `t`.
    pub(super) fn at(&self, t: Timestamp) -> WallTime {
        let counted = self.before + t.saturating_since(Timestamp::ZERO);
        let due = self.steps.iter().filter(|(at, _)| *at <= counted);
        due.fold(self.start + counted, |wall, (_, step)| step.applied(wall))
    }
}

impl SimClock {
    /// The instant of the run at which this clock has reached `t`: what a wait until `t` gives
    /// the scheduler.
    pub(crate) fn run_time(&self, t: Timestamp) -> RunTime {
        // Relaxed: a pace is set by the run's own thread before any other starts, or while it
        // holds the token.
        if !self.0.paced.load(Ordering::Relaxed) {
            return RunTime(t.as_nanos());
        }
        self.lock().pace.there(t)
    }
    /// The instant of the run for what leaves the machine at `t` of its own. Two neighbouring
    /// instants of the run may read the same on a slow clock: of them it is the present one.
    pub(crate) fn departure(&self, t: Timestamp) -> RunTime {
        if !self.0.paced.load(Ordering::Relaxed) {
            return RunTime(t.as_nanos());
        }
        let tl = self.lock();
        tl.pace.there(t).max(tl.reached)
    }
    /// The machine's first instant at which the run has passed `t`.
    pub(crate) fn passed(&self, t: u64) -> Timestamp {
        if !self.0.paced.load(Ordering::Relaxed) {
            return Timestamp::from_nanos(t);
        }
        self.lock().pace.passed(t)
    }
    /// The instant of the run at which something due at `t` happens; `None` while the machine has
    /// no power, when nothing of it happens.
    fn due(&self, t: Timestamp) -> Option<RunTime> {
        if !self.0.paced.load(Ordering::Relaxed) {
            return Some(RunTime(t.as_nanos()));
        }
        let tl = self.lock();
        tl.off.is_none().then(|| tl.pace.there(t))
    }
    /// The run has come to `t`; returns what the clock reads there, and `None` where it stands still
    /// for want of power.
    fn reach(&self, t: u64) -> Option<Timestamp> {
        if !self.0.paced.load(Ordering::Relaxed) {
            return Some(Timestamp::from_nanos(t));
        }
        let mut tl = self.lock();
        tl.reached = tl.reached.max(RunTime(t));
        tl.off.is_none().then(|| tl.pace.here(t))
    }
    /// Since when the machine has had no power; `None` while it has.
    pub(crate) fn off_since(&self) -> Option<RunTime> {
        if self.0.paced.load(Ordering::Relaxed) { self.lock().off } else { None }
    }
    /// How long the clock had counted since the run began when its machine booted.
    pub(crate) fn before_boot(&self) -> Duration {
        if self.0.paced.load(Ordering::Relaxed) { self.lock().wall.before } else { Duration::ZERO }
    }
    /// What this clock reads when the run is at `t`.
    pub(crate) fn machine_time(&self, t: u64) -> Timestamp {
        if !self.0.paced.load(Ordering::Relaxed) {
            return Timestamp::from_nanos(t);
        }
        self.lock().pace.here(t)
    }
}

impl SimClock {
    /// Sets how the clock runs from here: `drift` parts in a billion fast, from 0 at the run's
    /// instant `boot`. Its calendar time goes on over the boot, as a battery keeps it.
    pub(crate) fn pace(&self, drift: i32, boot: RunTime) {
        let mut tl = self.lock();
        tl.pace = Pace::new(drift, boot.0);
        tl.wall.before = tl.pace.before_boot();
        self.0.paced.store(tl.pace != Pace::EVEN, Ordering::Relaxed);
    }
    /// The machine loses its power at the run's `at`: the clock stands still, and what waited for it
    /// waits for nothing.
    pub(crate) fn power_off(&self, at: u64) {
        let mut tl = self.lock();
        tl.off = Some(RunTime(at));
        let timers = mem::take(&mut tl.timers);
        self.0.paced.store(true, Ordering::Relaxed);
        drop(tl);
        // A waker is the program's, and may do anything as it goes.
        drop(timers);
    }
    /// The machine boots at the run's `at`: the clock counts from 0 again, as fast as before, since
    /// its crystal is the same one. The calendar time goes on, as a battery keeps it. Returns what
    /// [`stays_off`](Self::stays_off) puts back when the boot fails.
    pub(crate) fn boot(&self, at: u64) -> Stood {
        let mut tl = self.lock();
        let stood = Stood {
            now: tl.now,
            reached: tl.reached,
            off: tl.off,
            boot: tl.pace.boot,
            before: tl.wall.before,
        };
        tl.pace.boot = at;
        tl.wall.before = tl.pace.before_boot();
        (tl.now, tl.reached, tl.off) = (Timestamp::ZERO, RunTime(at), None);
        self.0.paced.store(tl.pace != Pace::EVEN, Ordering::Relaxed);
        stood
    }
    /// The boot failed: the clock stands as it `stood`.
    pub(crate) fn stays_off(&self, stood: Stood) {
        let mut tl = self.lock();
        (tl.now, tl.reached, tl.off) = (stood.now, stood.reached, stood.off);
        (tl.pace.boot, tl.wall.before) = (stood.boot, stood.before);
        self.0.paced.store(true, Ordering::Relaxed);
    }
    /// Steps the calendar time, once the clock has counted `at` since the run began.
    pub(crate) fn step_wall(&self, at: Duration, step: WallStep) {
        self.lock().wall.steps.push((at, step));
    }
}

/// A part of a machine, as the run asks it: in the run's time, where the part keeps the
/// machine's.
pub(crate) struct OnMachine {
    pub(crate) machine: MachineId,
    pub(crate) clock: SimClock,
    pub(crate) source: Box<dyn Events>,
}

impl Events for OnMachine {
    fn next(&self) -> Option<u64> {
        let next = self.source.next()?;
        self.clock.due(Timestamp::from_nanos(next)).map(RunTime::as_nanos)
    }
    fn fire(&mut self, now: u64) -> Fired {
        let Some(now) = self.clock.reach(now) else { return Fired::default() };
        let fired = self.source.fire(now.as_nanos());
        Fired::on(self.machine, fired.events)
    }
    fn clock(&self) -> Option<(MachineId, Shown)> {
        let shown = || self.clock.off_since().map_or_else(|| Shown::At(self.clock.now_unobserved()), |since| Shown::OffSince(since.as_nanos()));
        (self.machine != MachineId::NONE).then(|| (self.machine, shown()))
    }
}

#[cfg(test)]
mod tests {
    use std::boxed::Box;

    use worldports::Timestamp;

    use super::{OnMachine, Pace, RunTime};
    use crate::{
        SimClock,
        sched::{
            core::Events,
            place::{Fired, MachineId},
            schedule::Rng,
        },
    };

    /// Every drift a clock may have, from a boot at once and from a later one: the run's instant of
    /// a deadline is the first at which the clock has reached it.
    #[test]
    fn the_run_reaches_a_deadline_when_the_machine_does_and_not_before() {
        let mut draws = Rng::new(7);
        for drift in (-1_000_000..=1_000_000).step_by(1_000) {
            for boot in [0, 40_000_001] {
                let pace = Pace::new(drift, boot);
                for _ in 0..10 {
                    // Of every size, up to about three months.
                    let nanos = draws.draw() >> (10 + draws.below(50));
                    let m = Timestamp::from_nanos(nanos);
                    let there = pace.there(m).as_nanos();
                    assert!(pace.here(there) >= m, "{drift} ppb: the run is at {there}, the clock at {} of {nanos}", pace.here(there));
                    let passed = pace.passed(there);
                    assert!(passed >= m && pace.there(passed).as_nanos() >= there, "{drift} ppb: {there} has passed at {passed}");
                    assert!(there == boot || pace.here(there - 1) < m, "{drift} ppb: {nanos} was reached before {there}");
                }
            }
        }
        assert_eq!(Pace::new(200_000, 0).there(Timestamp::from_nanos(100_000_000)), RunTime(99_980_004));
        assert_eq!(Pace::new(-200_000, 3).there(Timestamp::MAX), RunTime::NEVER);
    }

    /// One event, at an instant of its machine's.
    struct Once(Option<u64>);

    impl Events for Once {
        fn next(&self) -> Option<u64> {
            self.0
        }
        fn fire(&mut self, now: u64) -> Fired {
            Fired::on(MachineId::NONE, self.0.take_if(|at| *at <= now).map_or(0, |_| 1))
        }
    }

    #[test]
    fn a_part_reaches_its_machine_when_it_has_something_due_and_nobody_before() {
        let clock = SimClock::at_zero();
        clock.pace(200_000, RunTime(0));
        let mut part = OnMachine {
            machine: MachineId::at(1),
            clock,
            source: Box::new(Once(Some(100_000_000))),
        };
        assert_eq!(part.next(), Some(99_980_004));
        assert_eq!(part.fire(99_980_003), Fired::default());
        assert_eq!(part.fire(99_980_004), Fired { events: 1, machines: 0b100 });
        assert_eq!((part.next(), part.fire(100_000_000)), (None, Fired::default()));
    }
}
