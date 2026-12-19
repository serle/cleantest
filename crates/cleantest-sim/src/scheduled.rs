//! Scheduled runs of a test world: the steps run on threads that take turns, every choice
//! drawn from a seed, on time the scheduler moves; a run that fails is replayed from its
//! schedule.
//!
//! ```text
//!   SimWorld::each_seed(200, steps)
//!     for each seed: a fresh world ─► steps(world) on the run's own thread
//!                                       every world call is a point: the seed picks who runs
//!                                       no thread can run: time moves to the next deadline
//!     an end that is not "finished" ─► the schedule is written to a file, and the test
//!                                       fails with the report, the seed and the replay line
//! ```
//!
//! A run is one seed in one world. [`SimWorld::run_scheduled`] makes one run and answers how
//! it ended; [`SimWorld::each_seed`] is the test author's form.

mod seam;
mod sweep;
mod turns;

use core::time::Duration;
use std::{boxed::Box, string::String, sync::Arc, time::Instant, vec::Vec};

use cleantest_process::panic_text;

pub use self::seam::SimSeam;
pub(crate) use self::sweep::makes_a_run;
#[doc(hidden)]
pub use self::sweep::name_command;
pub use self::sweep::{CHECK_DETERMINISM_VAR, REPLAY_VAR, SEED_VAR, SEEDS_VAR, Sweep, WALL_LIMIT, sweep_runs};
pub(crate) use self::sweep::{made, sweep_over, test_name};
pub use crate::sched::rule::{ReplayError, StepGrowth, TIME_RULE_VERSION, Ticks, TimeRule};
use crate::{
    Machine, Process, SimWorld,
    clock::{OnMachine, RunTime, machine, scheduled_events},
    device::CardEvents,
    fabric::Fabric,
    machine_seed,
    sched::{
        core::{Config, Events, Recording, Stop, StopKind},
        rule::FIRST_STEP_RANGE,
        run::{self, Bounds, Prepared},
        schedule::{End, EndKind, Header, Rng, ScheduleError, digest},
    },
    several::ClockDecl,
};

/// One scheduled run's settings.
///
/// ```
/// use cleantest_sim::scheduled::{RunSettings, StepGrowth};
///
/// let mut settings = RunSettings::seeded(0x5eed_0042);
/// settings.rule.step_growth = StepGrowth::Quarter;
/// assert_eq!(settings.seed, 0x5eed_0042);
/// ```
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunSettings {
    /// The seed every choice of the run is drawn from.
    pub seed: u64,
    /// When the run's time moves.
    pub rule: TimeRule,
    /// End the run at any cycle of waits, also one a deadline would break.
    pub cycles_fail: bool,
    /// The call's place in the source, which a replay is matched by.
    pub place: String,
    /// The test's full name; empty when it is not known.
    pub test: String,
    /// The scenario's document as it stands at the call; empty with none.
    pub document: String,
    /// The real time the run may pass with no call of the world before the watchdog stops it
    /// (`Stopped::Outside`): 10 s.
    pub stall_after: Duration,
    /// The real time the run may pass making calls with no move of its time before the
    /// watchdog stops it (`Stopped::Standstill`): 60 s. A replay is bounded by its recording,
    /// and has none.
    pub still_after: Duration,
    /// On the machine's clock: how long one call may stay inside a real library before the
    /// watchdog stops the run (`Stopped::CallLimit`). `None`: the run is on simulated time.
    pub(crate) call_limit: Option<Duration>,
    /// The instant of real time a sweep's wall limit is spent at, shared by its runs.
    pub(crate) wall_until: Option<Instant>,
    /// The test whose sweep makes the run, as a failure names it: `None` for a run made alone.
    pub(crate) swept: Option<String>,
}

/// [`RunSettings::stall_after`]'s default.
pub const STALL_AFTER: Duration = Duration::from_secs(10);
/// [`RunSettings::still_after`]'s default.
pub const STILL_AFTER: Duration = Duration::from_secs(60);

/// How long one call may stay inside a real library, where no `call_limit` is declared.
pub const CALL_LIMIT: Duration = Duration::from_secs(20);

impl RunSettings {
    /// Returns the settings of a run under `seed`, with the default time rule, at the caller's
    /// place.
    #[must_use]
    #[track_caller]
    pub fn seeded(seed: u64) -> Self {
        let at = core::panic::Location::caller();
        Self {
            seed,
            rule: TimeRule::default(),
            cycles_fail: false,
            place: std::format!("{}:{}:{}", at.file(), at.line(), at.column()),
            test: String::new(),
            document: String::new(),
            stall_after: STALL_AFTER,
            still_after: STILL_AFTER,
            call_limit: None,
            wall_until: None,
            swept: None,
        }
    }
}

/// Why the scheduler stopped a run.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stopped {
    /// A cycle of waits none of which can end, or no runnable thread and nothing pending.
    Deadlock,
    /// Every runnable thread polls, and nothing can move time.
    Livelock,
    /// Too many scheduling points since time last moved.
    Budget,
    /// No runnable thread, and the next event lies past the horizon.
    Horizon,
    /// A cycle of waits, in a run that ends at any.
    Cycle,
    /// A replay's recorded choice could not be made, or the replay ran past its recording.
    Departed,
    /// A thread made no world call for the watchdog's bound of real time: it is blocked
    /// outside the world, or computes with no scheduling point.
    Outside,
    /// Scheduling points passed for the watchdog's bound of real time, and time never moved.
    Standstill,
    /// The sweep's wall limit of real time was spent while the run went on.
    WallLimit,
    /// On the machine's clock: one call stayed inside a real library for the run's `call_limit`.
    CallLimit,
}

/// How a scheduled run ended.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunEnded {
    /// The steps returned, and every thread they started ended.
    Finished,
    /// A panic escaped the steps: its payload, as std's hook prints it.
    Panicked(String),
    /// The scheduler stopped the run.
    Stopped {
        /// Why.
        kind: Stopped,
        /// The report: the kind's text, then each thread and what it waited for.
        report: String,
        /// Each thread alive at the stop and the call it was in.
        threads: Vec<(String, String)>,
    },
}

/// A scheduled run, as its caller sees it.
#[non_exhaustive]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RunReport {
    /// The run's seed.
    pub seed: u64,
    /// How it ended.
    pub end: RunEnded,
    /// The run's schedule: what [`SimWorld::replay_scheduled`] replays it from.
    pub schedule: Vec<u8>,
    /// The scheduling choices made.
    pub points: u64,
    /// What the run noted of itself: cycles of waits a deadline broke, forced moves of time
    /// beside a thread that reads the clock.
    pub notes: Vec<String>,
    /// The time the run took on its own clock.
    pub elapsed: Duration,
}

/// What a scheduled test over a real library is told when its world is on simulated time.
pub const NEEDS_REAL_CLOCK: &str = "write `.on_clock::<RealClock>()` before `each_seed`";

/// The steps' place in the binary, as a schedule records it: the distance from a function of
/// this crate, which is the same in every start of one binary.
pub(crate) fn place_of(steps: usize) -> u64 {
    let anchor = place_of as fn(usize) -> u64 as usize;
    steps.wrapping_sub(anchor) as u64
}

impl SimWorld {
    /// Runs `steps` in this world as one scheduled run under `settings`, and returns how it
    /// ended. The steps run on a thread started for them, the run's own; the caller waits.
    ///
    /// A world takes one scheduled run, made before anything else is done in it.
    ///
    /// ```
    /// use cleantest_sim::{SimWorld, scheduled::{RunEnded, RunSettings}};
    /// use worldports::{Threads, World};
    ///
    /// let world = SimWorld::new();
    /// let ran = world.run_scheduled(&RunSettings::seeded(7), |w| {
    ///     let theirs = w.clone();
    ///     let mut strike = w.threads().spawn("quote", move || { theirs.threads().yield_now(); 4500 }).expect("a thread");
    ///     assert_eq!(w.threads().join_by(&mut strike, worldports::Timestamp::MAX).expect("joined").expect("ended").ok(), Some(4500));
    /// });
    /// assert_eq!(ran.end, RunEnded::Finished);
    /// ```
    pub fn run_scheduled(&self, settings: &RunSettings, steps: impl FnOnce(Self) + Send + 'static) -> RunReport {
        self.scheduled(settings, None, 0, &[], steps)
    }

    /// Runs `steps` again under the recorded `schedule`: every choice is the recorded one. A
    /// replay that departs from the recording, or runs past it, ends [`Stopped::Departed`].
    ///
    /// # Errors
    ///
    /// [`ReplayError::TimeRuleDiffers`] when `rule` is not the recorded run's rule: time
    /// would move at other points, and the replay would be another run.
    ///
    /// # Panics
    ///
    /// When `schedule` is not a schedule.
    #[expect(clippy::result_large_err, reason = "the error carries both rules whole, to name each field that differs; a replay is not a hot path")]
    pub fn replay_scheduled(&self, schedule: &[u8], rule: &TimeRule, steps: impl FnOnce(Self) + Send + 'static) -> Result<RunReport, ReplayError> {
        let world = self.clone();
        replay_one(schedule, rule, &[], None, None, move || {
            world.attach_scheduled();
            steps(world);
        })
    }

    pub(crate) fn scheduled(&self, settings: &RunSettings, replay: Option<Recording>, program: u64, input: &[u8], steps: impl FnOnce(Self) + Send + 'static) -> RunReport {
        let world = self.clone();
        run_one(settings, &[], replay, program, input, move || {
            world.attach_scheduled();
            steps(world);
        })
    }

    /// Joins this world to the scheduled run the calling thread belongs to: the run's time is
    /// this world's clock's from here, and the clock's timers are the run's events. A world
    /// [`run_scheduled`](Self::run_scheduled) or [`each_seed`](Self::each_seed) hands to the
    /// steps is joined already; this is for a world the steps build themselves.
    ///
    /// # Panics
    ///
    /// On a thread that belongs to no scheduled run.
    pub fn attach_scheduled(&self) {
        let clock = worldports::World::clock(self);
        let real = run::with_core(|core, _| core.is_real());
        if real == Some(false)
            && let Some(library) = self.process().libraries.real()
        {
            panic!("`{library}` is real, and this run's time is simulated: {NEEDS_REAL_CLOCK}");
        }
        assert!(
            real.is_none_or(|real| real == clock.is_machine()),
            "attach_scheduled: a world on simulated time joins no run on the machine's clock, nor the other way round"
        );
        assert!(
            join_part(&self.process().machine, scheduled_events(clock)),
            "attach_scheduled: the calling thread belongs to no scheduled run"
        );
        let seed = run::with_core(|c, _| c.seed()).unwrap_or(0);
        self.process().ran_under(seed);
        self.process().state().begins_here();
        let machine = &self.process().machine;
        join_part(machine, Box::new(machine.network.events(seed)));
        let of_machine = machine_seed(seed, &machine.name);
        if let Some(travelling) = machine.network.links().fabric().events(of_machine) {
            join_part(machine, Box::new(travelling));
        }
        join_cards(machine, of_machine);
    }
}

/// Joins the machines that `worlds` lead, whose clocks run as `clocks` say, and the `fabric` between
/// them to the calling thread's run.
///
/// Time reaches them in the order it does in a machine alone: every clock, then every network, then
/// the links, then the cards and the processes. A parcel so never arrives on a machine whose clock
/// still shows the instant before.
pub(crate) fn attach_several(worlds: &[SimWorld], clocks: &[ClockDecl], fabric: &Arc<Fabric>) {
    let seed = run::with_core(|c, _| c.seed()).unwrap_or(0);
    let machines = || worlds.iter().map(|w| &w.process().machine);
    for (world, declared) in worlds.iter().zip(clocks) {
        let machine = &world.process().machine;
        if let Some(library) = world.process().libraries.real() {
            panic!("`{library}` of machine `{}` is real, and time is simulated in a run of several machines", machine.name);
        }
        machine.joins_run_of(seed);
        world.process().ran_under(seed);
        world.process().state().begins_here();
        let mut draws = Rng::new(machine_seed(machine.seed(), "clock"));
        machine.clock.pace(declared.drift.draw(&mut draws), RunTime::START);
        join_part(machine, scheduled_events(machine.clock.clone()));
    }
    for machine in machines() {
        join_part(machine, Box::new(machine.network.events(machine.seed())));
    }
    if let Some(travelling) = fabric.events(seed) {
        // It keeps the run's time, and says itself whom it reached.
        run::attach(Box::new(travelling), RunTime::START);
    }
    for machine in machines() {
        join_cards(machine, machine.seed());
    }
}

/// Joins the machine's cards, which draw from `seed`, and then its processes.
fn join_cards(machine: &Machine, seed: u64) {
    machine.cards.schedule(seed);
    join_part(machine, Box::new(CardEvents(Arc::clone(&machine.cards))));
    for process in machine.processes() {
        join_run(&process);
    }
}

/// Joins `process`, whose machine's events are the run's already, to the calling thread's run:
/// what moves only inside the process's own calls is told to the run, and its random bytes are the
/// run's seed's. Nothing off a run.
pub(crate) fn join_run(process: &Process) {
    if let Some(seed) = run::with_core(|core, _| core.seed()) {
        process.draws_under(seed);
    }
    let machine = &process.machine;
    join_part(machine, Box::new(turns::Turns::of(process, machine.clock.now_unobserved())));
}

/// Joins a part of `machine` to the calling thread's run, on the machine's clock. `false` off a
/// run.
fn join_part(machine: &Machine, source: Box<dyn Events>) -> bool {
    let clock = machine.clock.clone();
    let now = clock.run_time(clock.now_unobserved());
    run::attach(Box::new(OnMachine { machine: machine.id, clock, source }), now)
}

/// Replays the recorded `schedule` with `body` as the run's own thread.
#[expect(clippy::result_large_err, reason = "the error carries both rules whole, to name each field that differs; a replay is not a hot path")]
pub(crate) fn replay_one(
    schedule: &[u8],
    rule: &TimeRule,
    machines: &[String],
    call_limit: Option<Duration>,
    swept: Option<String>,
    body: impl FnOnce() + Send + 'static,
) -> Result<RunReport, ReplayError> {
    let (header, recording) = read_schedule(schedule).unwrap_or_else(|e| panic!("replay: {e}"));
    if header.machines != machines {
        return Err(ReplayError::MachinesDiffer {
            recorded: header.machines,
            requested: machines.to_vec(),
        });
    }
    let differing = header.rule.differing(rule);
    if !differing.is_empty() && call_limit.is_none() {
        return Err(ReplayError::TimeRuleDiffers {
            recorded: header.rule,
            requested: *rule,
        });
    }
    let settings = RunSettings {
        seed: header.seed,
        rule: header.rule,
        cycles_fail: false,
        place: header.place,
        test: header.test,
        document: header.document,
        stall_after: STALL_AFTER,
        still_after: STILL_AFTER,
        call_limit,
        wall_until: None,
        swept,
    };
    let mut ran = run_one(&settings, machines, Some(recording), header.program, &[], body);
    // The input is not this call's to know: the header keeps the recorded run's.
    if let Ok((mut replayed, len)) = Header::read(&ran.schedule) {
        replayed.input_len = header.input_len;
        replayed.input_digest = header.input_digest;
        let mut schedule = replayed.to_bytes();
        schedule.extend_from_slice(&ran.schedule[len..]);
        ran.schedule = schedule;
    }
    Ok(ran)
}

/// Makes one scheduled run of `body`, on a thread started for it. The body joins each world it
/// uses to the run ([`SimWorld::attach_scheduled`]). `machines` names the run's, where it has
/// several.
pub(crate) fn run_one(settings: &RunSettings, machines: &[String], replay: Option<Recording>, program: u64, input: &[u8], body: impl FnOnce() + Send + 'static) -> RunReport {
    let (least, most) = FIRST_STEP_RANGE;
    assert!(
        (least..=most).contains(&settings.rule.first_step),
        "`clock: {{ first_step: {:?} }}` is outside {least:?} to {most:?}",
        settings.rule.first_step
    );
    let config = Config {
        seed: settings.seed,
        rule: settings.rule,
        start: if settings.call_limit.is_some() { machine::now() } else { 0 },
        cycles_fail: settings.cycles_fail,
        replay,
        machines: machines.to_vec(),
        real: settings.call_limit.is_some(),
    };
    let prepared = Prepared::new(config, settings.swept.clone());
    let bounds = Bounds {
        stall_after: settings.stall_after,
        still_after: settings.still_after,
        call_limit: settings.call_limit.unwrap_or(CALL_LIMIT),
        wall_until: settings.wall_until,
    };
    let ran = prepared.run(bounds, Box::new(body));
    let mut watchdog = 0;
    let (kind, end) = match (ran.stop, ran.panic) {
        (Some(stop), _) => {
            let kind = match stop.kind {
                StopKind::Deadlock => Stopped::Deadlock,
                StopKind::Livelock => Stopped::Livelock,
                StopKind::Budget => Stopped::Budget,
                StopKind::Horizon => Stopped::Horizon,
                StopKind::Cycle => Stopped::Cycle,
                StopKind::Departed | StopKind::RecordingEnded => Stopped::Departed,
                StopKind::Outside => Stopped::Outside,
                StopKind::Stalled => Stopped::Standstill,
                StopKind::WallLimit => Stopped::WallLimit,
                StopKind::CallLimit => Stopped::CallLimit,
            };
            watchdog = match stop.kind {
                StopKind::Outside => OUTSIDE,
                StopKind::Stalled => STALLED,
                StopKind::WallLimit => WALL_LIMITED,
                StopKind::CallLimit => CALL_LIMITED,
                _ => 0,
            };
            let end = RunEnded::Stopped {
                kind,
                report: stop.report,
                threads: ran.threads.clone(),
            };
            (EndKind::Stopped, end)
        }
        (None, Some(payload)) => (EndKind::Panicked, RunEnded::Panicked(panic_text(&*payload))),
        (None, None) => (EndKind::Finished, RunEnded::Finished),
    };
    let header = Header {
        seed: settings.seed,
        rule: settings.rule,
        program,
        input_len: input.len() as u64,
        input_digest: digest(input),
        place: settings.place.clone(),
        test: settings.test.clone(),
        document: settings.document.clone(),
        machines: machines.to_vec(),
    };
    let mut schedule = header.to_bytes();
    schedule.extend_from_slice(&ran.choices);
    let text = match &end {
        RunEnded::Finished => String::new(),
        RunEnded::Panicked(payload) => payload.clone(),
        RunEnded::Stopped { report, .. } => report.clone(),
    };
    let trailer = End {
        kind,
        points: ran.points,
        text,
        threads: if kind == EndKind::Stopped { ran.threads } else { Vec::new() },
        signal: watchdog,
    };
    schedule.extend_from_slice(&trailer.to_trailer());
    RunReport {
        seed: settings.seed,
        end,
        schedule,
        points: ran.points,
        notes: ran.notes,
        elapsed: Duration::from_nanos(ran.now.saturating_sub(ran.start)),
    }
}

/// What a stopped run's trailer holds where a crashed run's holds its signal: the watchdog's
/// stop, which came at a moment of real time and not at a point of the schedule.
const OUTSIDE: i32 = 1;
const STALLED: i32 = 2;
const WALL_LIMITED: i32 = 3;
const CALL_LIMITED: i32 = 4;

/// A schedule's header and its recording.
pub(crate) fn read_schedule(schedule: &[u8]) -> Result<(Header, Recording), ScheduleError> {
    let (header, len) = Header::read(schedule)?;
    let rest = &schedule[len..];
    let recording = match End::from_trailer(rest) {
        Some((end, entries)) => {
            let kind = match (end.kind, end.signal) {
                (EndKind::Stopped, OUTSIDE) => Some(StopKind::Outside),
                (EndKind::Stopped, STALLED) => Some(StopKind::Stalled),
                (EndKind::Stopped, WALL_LIMITED) => Some(StopKind::WallLimit),
                (EndKind::Stopped, CALL_LIMITED) => Some(StopKind::CallLimit),
                _ => None,
            };
            Recording {
                entries: rest[..entries].to_vec(),
                cut_off: false,
                watchdog: kind.map(|kind| Stop {
                    kind,
                    report: end.text,
                    point: end.points,
                }),
                threads: end.threads,
            }
        }
        None => Recording {
            entries: rest.to_vec(),
            cut_off: true,
            watchdog: None,
            threads: Vec::new(),
        },
    };
    Ok((header, recording))
}

/// A schedule's recorded end, for a report: `None` when the recording was cut off.
pub(crate) fn recorded_end(schedule: &[u8]) -> Option<End> {
    let (_, len) = Header::read(schedule).ok()?;
    End::from_trailer(&schedule[len..]).map(|(end, _)| end)
}
