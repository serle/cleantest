//! Scenarios: steps as data (mode 1, `T::scenario`) and steps in code (mode 2,
//! `Scenario::from_yaml`), with the crossing between them (`run_into`, `with_sut`).

use core::{
    cell::{Cell, RefCell},
    marker::PhantomData,
    panic::Location,
};
use std::cell::OnceCell;

use cleantest_contract::SimWorld;
use serde_yaml_ng::Mapping;
use worldports::WallTime;

use self::keys::{MODE1_KEYS, MODE2_KEYS};
use crate::{
    against::Model,
    clock::{Sim, SimClock},
    error::Error,
    fluent::Shared,
};

/// The `S` of a scenario whose steps the test performs in code (mode 2).
///
/// `Scenario` alone. A local type, so the compiler knows it is not [`Scripted`](cleantest_contract::Scripted) and both modes can
/// have a `from_file` (what `#[each_file]` calls through the parameter's type).
#[derive(Debug)]
pub struct CodeSteps;

/// Who performs a scenario's steps.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Steps {
    /// The runner performs them from the YAML's verbs (mode 1, `T::scenario`).
    AsData,
    /// The test performs them in its own code (mode 2, `Scenario::from_yaml`).
    InCode,
}

impl Steps {
    /// Returns the top-level keys a scenario of these steps may write.
    pub(crate) fn keys(self) -> &'static [&'static str] {
        match self {
            Self::AsData => MODE1_KEYS,
            Self::InCode => MODE2_KEYS,
        }
    }
}

/// A scenario: a test's setup, steps and expectations as YAML. `S` is the type its steps drive
/// (`T::scenario`, steps as data), or `()` when the test performs the steps in code.
///
/// A scenario must be used: dropped unrun, or with steps, checks or `expect:` never checked,
/// it fails the test.
#[must_use = "a scenario checks nothing until it runs: call `.run()` (or, in code, make its checks)"]
pub struct Scenario<S = CodeSteps> {
    source: String,
    /// Where the test made it: a failure raised when it is dropped names this line.
    at: &'static Location<'static>,
    doc: Mapping,
    next: Cell<usize>,
    sh: Shared,
    finished: Cell<bool>,
    performed: RefCell<Vec<String>>,
    armed: bool,
    /// Who performs the steps: the runner, from the verbs (mode 1), or the test (mode 2).
    steps: Steps,
    awaited: bool,
    /// `run_into`: the test checks the value in code, so the run need not check anything.
    hands_over: bool,
    /// Checks made on the loading thread when the scenario loaded (`crate::ledger::checks_made`).
    made_at: u64,
    /// Mode 1: a load error found by `T::scenario`, reported by the run (`run`/`try_run`), so
    /// every load error of a scenario of steps arrives on one channel.
    load_error: Option<Error>,
    clock: Option<SimClock>,
    /// The scenario's world, built at the first `s.world()` (or by the runner for a world SUT).
    world: OnceCell<SimWorld>,
    sim: Option<Sim>,
    /// `world: { clock: { at } }`: where the scenario's clock starts (under `run_in`, the sim's is moved there).
    clock_at: Option<WallTime>,
    start: Option<S>,
    /// Mode 2: the `as:` names `s.get` has read (an `as:` nothing reads is a failure).
    read_names: RefCell<Vec<String>>,
    /// `.against::<M>()`: the models the steps also run against.
    against: Vec<Model>,
    /// The scenario's progress (`Scenario::progress`) when `s.world()` last returned: unchanged
    /// at the drop, the drop ends the statement that made the world.
    world_at: Cell<Option<(u64, usize, usize)>>,
    /// Mode 2: this is the end of a scenario dropped while its world was held
    /// ([`Scenario::world`]), parked until the world's last handle drops; it ends at its own drop.
    parked: bool,
    _s: PhantomData<S>,
}

mod build;
mod checkpoints;
mod common;
mod drive;
mod in_code;
mod keys;
mod load;
mod names;
mod run;
mod scheduled;
mod script;
mod start;
mod step;
mod steps;
mod walk;
mod world;
#[cfg(feature = "generate")]
pub(crate) use self::run::Generated;
#[cfg(feature = "generate")]
pub(crate) use self::run::run_doc;
pub(crate) use self::scheduled::{CLOCK_KEYS, sweep_of};
pub use self::{
    in_code::{AsyncStepFn, StepFn},
    run::{Run, Runs},
    scheduled::{RealClockScenario, Scheduled, ScheduledExt},
    script::{Loads, SutExt, TestWorldExt},
};
pub(crate) use self::{
    keys::world_clock,
    load::{load, split_entry, step_of},
    step::vacuous,
};
