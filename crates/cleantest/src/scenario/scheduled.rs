//! A scheduled scenario: its steps run once per seed, each run's threads taking turns the seed
//! draws, on time the scheduler moves.
//!
//! ```text
//!   world:
//!     threads: { seeds: 200 }            how many seeds (from 1), or `seed: 0x5eed0042` for one;
//!                                        `stall_after`, `still_after`, `wall_limit`: real time
//!     clock:   { step_growth: quarter }  the time rule's keys, beside `at:`
//!
//!   Scenario::from_yaml(YAML).each_seed(|s| { let w = s.world(); .. });
//! ```
//!
//! Each run loads the document again, as it stands at the call, and builds its world from it.

use core::{marker::PhantomData, ops::Deref, panic::Location, time::Duration};
use std::path::Path;

use cleantest_contract::{
    Blocking, RealClock, RealClockWorld, Scripted, SimClock, SimWorld,
    scheduled::{CALL_LIMIT, NEEDS_REAL_CLOCK, StepGrowth, Sweep, sweep_runs},
};
use serde_yaml_ng::{Mapping, Value as Y};

use crate::{
    CodeSteps, FailureKind, Scenario,
    failure::{fail_test, render},
    scenario::{Error, Steps, load, script::deferred},
    support::{inline, read},
    value::parse_duration,
};

/// The keys of `world.clock:` that set a scheduled run's time rule.
pub(crate) const CLOCK_KEYS: [&str; 6] = ["step_growth", "first_step", "idle_after", "force_after", "stuck_after", "horizon"];
/// The keys of `world.threads:`.
const THREADS_KEYS: [&str; 8] = ["seeds", "seed", "cycles", "max_unyielding", "stall_after", "still_after", "wall_limit", "call_limit"];
/// The ones that say something of simulated time, which a run on the machine's clock has none of.
const SIMULATED_ONLY: [&str; 2] = ["max_unyielding", "still_after"];

/// Why a key about simulated time is refused.
const ON_MACHINE: &str = "it is about simulated time, and this scenario's clock is the machine's (`on_clock::<RealClock>()`), which nothing moves";

/// Why a sweep that names no seeds is refused.
const NO_SEEDS: &str = "a scheduled scenario says which seeds it runs, and this one does not: write `world: { threads: { seeds: 200 } }` for how many, or `seed: 0x5eed0042` there for one";

/// What a scheduled scenario of steps as data is told of a real library.
const IN_CODE: &str = "write its steps in code, `Scenario::from_file(..).on_clock::<RealClock>().each_seed(..)`";

/// Whether `world.<part>.<key>` is a key of a scheduled run, which `.set(..)` may add.
pub(super) fn settable(part: &str, key: &str) -> bool {
    (part == "threads" && THREADS_KEYS.contains(&key)) || (part == "clock" && CLOCK_KEYS.contains(&key))
}

/// Whether the document says which seeds to run: `world.threads.seeds:` or `seed:`.
fn declares_seeds(doc: &Mapping) -> bool {
    let threads = doc.get("world").and_then(|w| w.get("threads"));
    ["seeds", "seed"].iter().any(|key| threads.and_then(|t| t.get(*key)).is_some())
}

fn count(key: &str, v: &Y) -> Result<u64, Error> {
    v.as_u64().ok_or_else(|| Error::World(format!("world.{key}: a whole number")))
}

fn length(key: &str, v: &Y) -> Result<Duration, Error> {
    let text = v.as_str().ok_or_else(|| Error::World(format!("world.{key}: a duration (`1us`, `250ms`, `1h`)")))?;
    parse_duration(text).map_err(|e| Error::World(format!("world.{key}: {e}")))
}

/// A bound of real time: a duration above zero.
fn bound(key: &str, v: &Y) -> Result<Duration, Error> {
    let d = length(key, v)?;
    if d.is_zero() {
        return Err(Error::World(format!("world.{key}: above zero; a bound of zero would stop every run at once")));
    }
    Ok(d)
}

/// Reads the sweep a document declares: `world.threads:` and the time rule under `world.clock:`;
/// `real`: its runs are on the machine's clock.
pub(crate) fn sweep_of(doc: &Mapping, text: String, real: bool) -> Result<Sweep, Error> {
    let mut sweep = Sweep::seeds(1);
    sweep.call_limit = real.then_some(CALL_LIMIT);
    sweep.document = text;
    let world = doc.get("world").and_then(Y::as_mapping);
    if let Some(threads) = world.and_then(|w| w.get("threads")) {
        let Y::Mapping(threads) = threads else {
            return Err(Error::World(format!("world.threads: a mapping of {}", THREADS_KEYS.join(", "))));
        };
        for (k, v) in threads {
            match k.as_str().unwrap_or_default() {
                key if real && SIMULATED_ONLY.contains(&key) => {
                    return Err(Error::World(format!("world.threads.{key}: {ON_MACHINE}")));
                }
                "call_limit" if real => sweep.call_limit = Some(bound("threads.call_limit", v)?),
                "call_limit" => {
                    return Err(Error::World(format!(
                        "world.threads.call_limit: how long one call may stay inside a real library, and this world has none: {NEEDS_REAL_CLOCK}"
                    )));
                }
                "seeds" => {
                    sweep.count = count("threads.seeds", v)?;
                    if sweep.count == 0 {
                        return Err(Error::World("world.threads.seeds: 0 would run nothing and pass; seeds count from 1".into()));
                    }
                }
                "seed" => sweep.seed = Some(count("threads.seed", v)?),
                "cycles" => {
                    sweep.cycles_fail = match v.as_str() {
                        Some("fail") => true,
                        Some("note") => false,
                        _ => return Err(Error::World("world.threads.cycles: `fail` or `note`".into())),
                    }
                }
                "max_unyielding" => sweep.rule.max_unyielding = count("threads.max_unyielding", v)?,
                "stall_after" => sweep.stall_after = bound("threads.stall_after", v)?,
                "still_after" => sweep.still_after = bound("threads.still_after", v)?,
                "wall_limit" => sweep.wall_limit = bound("threads.wall_limit", v)?,
                other => {
                    return Err(Error::World(format!(
                        "`world.threads.{other}:` is not a key of the threads; expected one of {}",
                        THREADS_KEYS.join(", ")
                    )));
                }
            }
        }
    }
    if real && world.is_some_and(|w| w.contains_key("clock")) {
        return Err(Error::World(format!("world.clock: {ON_MACHINE}")));
    }
    if let Some(Y::Mapping(clock)) = world.and_then(|w| w.get("clock")) {
        for (k, v) in clock {
            let small = |key: &str| count(key, v).and_then(|n| u32::try_from(n).map_err(|_| Error::World(format!("world.{key}: at most {}", u32::MAX))));
            match k.as_str().unwrap_or_default() {
                "step_growth" => {
                    let named = v.as_str().and_then(StepGrowth::named);
                    sweep.rule.step_growth = named.ok_or_else(|| Error::World("world.clock.step_growth: one of half, quarter, eighth, sixteenth".into()))?;
                }
                "first_step" => {
                    sweep.rule.first_step = length("clock.first_step", v)?;
                    if !(Duration::from_nanos(1)..=Duration::from_millis(1)).contains(&sweep.rule.first_step) {
                        return Err(Error::World("world.clock.first_step: from 1ns to 1ms".into()));
                    }
                }
                "idle_after" => sweep.rule.idle_after = small("clock.idle_after")?,
                "force_after" => sweep.rule.force_after = small("clock.force_after")?,
                "stuck_after" => sweep.rule.stuck_after = count("clock.stuck_after", v)?,
                "horizon" => sweep.rule.horizon = length("clock.horizon", v)?,
                _ => {}
            }
        }
    }
    if !declares_seeds(doc) {
        return Err(Error::World(NO_SEEDS.into()));
    }
    Ok(sweep)
}

impl Scenario<CodeSteps> {
    /// Runs `steps` once for each seed the document declares (`world: { threads: { seeds: 200 } }`,
    /// or `seed:` for one), each run scheduled, with a scenario of its own loaded from this one's
    /// document as it stands now: a `.set(..)` made before the call is in
    /// every run. A run that does not finish fails the test with the run's report, its seed
    /// and the schedule file that replays it.
    ///
    /// The steps are a function that captures nothing: what a run needs is in the document,
    /// or made by the steps.
    ///
    /// ```
    /// use cleantest::prelude::*;
    /// use worldports::{Timestamp, prelude::*};
    ///
    /// Scenario::from_yaml("world: { threads: { seeds: 20 }, fs: { files: { /etc/desk.yaml: 'strike: 4500' } } }").each_seed(|s| {
    ///     let w = s.world();
    ///     let theirs = w.clone();
    ///     let mut reader = w.threads().spawn("reader", move || theirs.fs().read_to_string("/etc/desk.yaml")).expect("a thread");
    ///     let read = w.threads().join_by(&mut reader, Timestamp::MAX).expect("joined").expect("ended").expect("no panic");
    ///     expect(&read.expect("declared").as_str()).eq("strike: 4500");
    /// });
    /// ```
    ///
    /// # Panics
    ///
    /// When the document names no seeds; when `world.threads:` or the time rule's keys do not
    /// load; when a run does not finish;
    /// and under `CLEANTEST_CHECK_DETERMINISM=1` when two runs of one seed differ.
    #[track_caller]
    pub fn each_seed(mut self, steps: fn(Self)) {
        // This scenario is the document's carrier: its runs' scenarios make the checks.
        self.armed = false;
        let source = self.source.clone();
        let text = serde_yaml_ng::to_string(&self.doc).unwrap_or_else(|e| panic!("each_seed: the document does not print: {e}"));
        let at = self.at;
        let sweep = sweep_of(&self.doc, text.clone(), false).unwrap_or_else(|e| fail_test(at, render(&source, &[(FailureKind::Load, e.to_string())])));
        sweep_runs(&sweep, steps as usize, || {
            let (source, text) = (source.clone(), text.clone());
            let body: Box<dyn FnOnce() + Send> = Box::new(move || {
                let mut s: Self = load(source.clone(), &text, Steps::InCode).unwrap_or_else(|e| fail_test(at, render(&source, &[(FailureKind::Load, e.to_string())])));
                s.at = at;
                let world = s.world_or().unwrap_or_else(|e| fail_test(at, render(&source, &[(FailureKind::Load, e.to_string())])));
                refuse_real(&world, NEEDS_REAL_CLOCK).unwrap_or_else(|e| fail_test(at, render(&source, &[(FailureKind::Load, e.to_string())])));
                world.attach_scheduled();
                steps(s);
            });
            ((), body)
        });
    }
}

/// A world on simulated time serves no real library: it has no door for one, and promises a
/// replay no real one keeps.
fn refuse_real(world: &SimWorld, instead: &str) -> Result<(), Error> {
    match world.real_library() {
        Some(library) => Err(Error::World(format!("libraries: `{library}` is real, and this scenario's time is simulated: {instead}"))),
        None => Ok(()),
    }
}

mod sealed {
    pub trait Sealed {}
    impl Sealed for cleantest_contract::RealClock {}
}

/// A clock [`Scenario::on_clock`] takes: [`RealClock`].
#[doc(hidden)]
pub trait ScenarioClock: sealed::Sealed {
    /// The scenario on it.
    type On;
    /// `scenario`, on it.
    fn on(scenario: Scenario<CodeSteps>) -> Self::On;
}
impl ScenarioClock for RealClock {
    type On = RealClockScenario;
    fn on(mut scenario: Scenario<CodeSteps>) -> RealClockScenario {
        scenario.clock = Some(SimClock::machine());
        RealClockScenario(scenario)
    }
}

impl Scenario<CodeSteps> {
    /// Puts the scenario's runs on the machine's clock, where a library may be real
    /// (`libraries: { libsqlite3.so.0: { backend: real } }`): the seed still chooses who runs
    /// next, a sleep takes as long as it says, one thread at a time is inside the library, and
    /// a thread of the library's own may call the program.
    ///
    /// ```
    /// use core::time::Duration;
    /// use cleantest::prelude::*;
    /// use worldports::prelude::*;
    ///
    /// Scenario::from_yaml("world: { threads: { seeds: 3, call_limit: 5s } }").on_clock::<RealClock>().each_seed(|s| {
    ///     let w = s.world();
    ///     let before = w.clock().now();
    ///     w.clock().sleep_by(before + Duration::from_millis(1));
    ///     expect(&(w.clock().now() >= before + Duration::from_millis(1))).eq(true);
    /// });
    /// ```
    #[must_use]
    pub fn on_clock<C: ScenarioClock>(self) -> C::On {
        C::on(self)
    }
}

/// A scenario whose runs are on the machine's clock ([`Scenario::on_clock`]): a [`Scenario`] in
/// every other way, which it derefs to.
#[must_use = "a scheduled scenario does nothing until `.each_seed(..)`"]
pub struct RealClockScenario(Scenario<CodeSteps>);

impl Deref for RealClockScenario {
    type Target = Scenario<CodeSteps>;
    fn deref(&self) -> &Scenario<CodeSteps> {
        &self.0
    }
}

impl RealClockScenario {
    /// Returns the scenario's world, as [`Scenario::world`].
    ///
    /// # Panics
    ///
    /// As [`Scenario::world`].
    #[track_caller]
    pub fn world(&self) -> RealClockWorld {
        RealClockWorld::of(self.0.world()).unwrap_or_else(|| unreachable!("the scenario's clock is the machine's"))
    }
    /// Runs `steps` once for each seed the document declares, as [`Scenario::each_seed`], each
    /// run on the machine's clock. A seed that fails may not repeat: the report says so, and a
    /// replay follows the recorded choices while they fit and is judged by how it ends.
    ///
    /// # Panics
    ///
    /// When `world.threads:` does not load, or the document names simulated time (`world.clock:`);
    /// when a run does not finish.
    #[track_caller]
    pub fn each_seed(self, steps: fn(Self)) {
        let Self(mut carrier) = self;
        carrier.armed = false;
        let (source, at) = (carrier.source.clone(), carrier.at);
        let fail = move |source: &str, e: &Error| -> ! { fail_test(at, render(source, &[(FailureKind::Load, e.to_string())])) };
        let text = serde_yaml_ng::to_string(&carrier.doc).unwrap_or_else(|e| panic!("each_seed: the document does not print: {e}"));
        let sweep = sweep_of(&carrier.doc, text.clone(), true).unwrap_or_else(|e| fail(&source, &e));
        sweep_runs(&sweep, steps as usize, || {
            let (source, text) = (source.clone(), text.clone());
            let body: Box<dyn FnOnce() + Send> = Box::new(move || {
                let mut s = load(source.clone(), &text, Steps::InCode).unwrap_or_else(|e| fail(&source, &e));
                s.at = at;
                let s = <RealClock as ScenarioClock>::on(s);
                s.0.world_or().unwrap_or_else(|e| fail(&source, &e)).attach_scheduled();
                steps(s);
            });
            ((), body)
        });
    }
}

/// The doors of a scheduled scenario whose steps are data, for a type with `#[sut]`:
/// `Desk::scheduled(yaml).run()` and `Desk::scheduled_file(path).run()`.
pub trait ScheduledExt: Scripted<Mode = Blocking> + Sized + 'static {
    /// Loads an inline scheduled scenario for this type: its steps run once per seed the
    /// document declares (`world: { threads: { seeds: 200 } }`), each run scheduled.
    ///
    /// ```
    /// # use cleantest::prelude::*;
    /// #[derive(serde::Deserialize, Report)]
    /// struct Strikes { held: Vec<u32> }
    /// #[sut]
    /// impl Strikes {
    ///     #[verb]
    ///     fn add(&mut self, k: u32) { self.held.push(k) }
    /// }
    /// Strikes::scheduled("{ world: { threads: { seeds: 5 } }, sut: { held: [] }, steps: [ { add: 4500 } ], expect: { held: [4500] } }").run();
    /// ```
    #[track_caller]
    fn scheduled(yaml: &str) -> Scheduled<Self> {
        Scheduled::new(inline(), String::from(yaml))
    }
    /// Loads a scheduled scenario file (relative to the package root) for this type.
    ///
    /// # Panics
    ///
    /// When the file cannot be read: the test fails naming the path.
    #[track_caller]
    fn scheduled_file(path: impl AsRef<Path>) -> Scheduled<Self> {
        let (source, text) = read(path.as_ref());
        Scheduled::new(source, text)
    }
}
impl<S: Scripted<Mode = Blocking> + 'static> ScheduledExt for S {}

/// A scheduled scenario of steps as data, loaded and not yet run: each run loads the document
/// again and builds its world from it.
#[must_use = "a scheduled scenario does nothing until `.run()` or `.each_seed(..)`"]
pub struct Scheduled<S> {
    source: String,
    text: String,
    at: &'static Location<'static>,
    sut: PhantomData<fn() -> S>,
}

impl<S: Scripted<Mode = Blocking> + 'static> Scheduled<S> {
    #[track_caller]
    fn new(source: String, text: String) -> Self {
        Self {
            source,
            text,
            at: Location::caller(),
            sut: PhantomData,
        }
    }
    /// Runs the document's steps once per seed. A run that does not finish, or whose steps
    /// fail, fails the test with its seed and the schedule file that replays it.
    ///
    /// # Panics
    ///
    /// As [`Scheduled::each_seed`].
    #[track_caller]
    pub fn run(self) {
        self.each_seed(run_steps::<S>);
    }
    /// Runs `steps` once per seed, each handed a scenario loaded for that run, to look at the
    /// result as well: `Desk::scheduled(YAML).each_seed(|s| { let w = s.world(); s.run(); .. })`.
    ///
    /// # Panics
    ///
    /// When the document does not load or names no seeds, or `world.threads:` or the time rule's keys do not;
    /// when a run does not finish; and under `CLEANTEST_CHECK_DETERMINISM=1` when two runs of
    /// one seed differ.
    #[track_caller]
    pub fn each_seed(self, steps: fn(Scenario<S>)) {
        let Self { source, text, at, .. } = self;
        let fail = |e: Error| -> ! { fail_test(at, render(&source, &[(FailureKind::Load, e.to_string())])) };
        let mut carrier: Scenario<S> = deferred(source.clone(), &text);
        // The carrier only reads the document: the runs' scenarios make the checks.
        carrier.armed = false;
        if let Some(e) = carrier.load_error.take() {
            fail(e);
        }
        let sweep = sweep_of(&carrier.doc, text.clone(), false).unwrap_or_else(|e| fail(e));
        sweep_runs(&sweep, steps as usize, || {
            let (source, text) = (source.clone(), text.clone());
            let body: Box<dyn FnOnce() + Send> = Box::new(move || {
                let mut s: Scenario<S> = deferred(source.clone(), &text);
                s.at = at;
                let world = s.world_or().unwrap_or_else(|e| fail_test(at, render(&source, &[(FailureKind::Load, e.to_string())])));
                refuse_real(&world, IN_CODE).unwrap_or_else(|e| fail_test(at, render(&source, &[(FailureKind::Load, e.to_string())])));
                world.attach_scheduled();
                steps(s);
            });
            ((), body)
        });
    }
}

/// The steps of a scheduled scenario of steps as data: its run.
fn run_steps<S: Scripted<Mode = Blocking>>(s: Scenario<S>) {
    s.run();
}
