//! cleantest: tests as data. A test is an ordinary `#[test] fn`; this crate gives it doors:
//!
//! | intent | door |
//! |---|---|
//! | one value | [`expect`]`(&v)` and a matcher: `.is(yaml)`, `.le(other)`, … |
//! | a check inside a scenario | `s.expect(&v)` (the same chain; joins the scenario's report) |
//! | many rows | [`table`]`(f, rows)` |
//! | steps as data | `T::scenario(yaml).run()`, `T::scenario_file(path).run()` ([`SutExt`]) |
//! | steps in code | [`Scenario::from_yaml`] / [`Scenario::from_file`], then `build`/`sut`, any code, `check` |
//! | several machines | [`several::Cluster::from_yaml`]`(yaml).each_seed(steps)` |
//! | a directory | [`each_file`] on `fn name(s: Scenario<T>)` |
//! | skip on this host | `requires:` in a scenario; `return` [`skip`]`(why)` in code |
//!
//! ```
//! use cleantest::prelude::*;
//!
//! let strikes = vec![5000, 5050];
//! expect(&strikes).len(2).each(m::le(5100));
//! ```
//!
//! A test of the failure report itself runs the scenario with `try_run`, which hands the
//! failure back instead of failing the test:
//!
//! ```
//! use cleantest::{FailureKind, prelude::*};
//!
//! #[derive(serde::Deserialize, Report)]
//! struct Quote { bid: f64, ask: f64 }
//! #[sut]
//! impl Quote {
//!     #[verb]
//!     fn bid(&mut self, px: f64) { self.bid = px }
//! }
//!
//! let f = Quote::scenario("{ sut: { bid: 12.10, ask: 12.15 }, steps: [ { bid: 12.20 } ], expect: { bid: { $le: 12.15 }, .. } }")
//!     .try_run()
//!     .unwrap_err();
//! assert_eq!(f.kind(), FailureKind::Mismatch);
//! assert!(f.to_string().contains("bid: expected <= 12.15, got 12.2"));
//! ```
//!
//! A value checks only when its type reports itself, and a scenario runs only on a SUT:
//!
//! ```compile_fail
//! use cleantest::prelude::*;
//!
//! struct Opaque;
//! expect(&Opaque).is("{}");
//! ```

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest builds on Linux only");

// The name the macros write inside this crate's own tests and doc-tests as well as outside it.
extern crate self as cleantest;

mod against;
mod alloc_count;
mod clock;
mod cover;
mod error;
mod failure;
mod fluent;
mod fork_server;
#[cfg(feature = "generate")]
mod generate;
mod kernel;
mod ledger;
mod poll;
pub mod prelude;
mod rows;
mod scenario;
pub mod several;
mod size;
mod support;
pub mod sweep;
mod value;
mod world;

#[cfg(test)]
mod tests;

/// The traits crate, for the derives and `#[sut]` in a crate whose one dependency is
/// `cleantest`: the generated code names `::cleantest::__traits::…` there.
#[doc(hidden)]
pub use cleantest_contract as __traits;
/// The traits whose derives share their name; the derives are this crate's entries below.
pub use cleantest_contract::__private::traits_only::{PodFields, Report};
/// The one duration grammar (`250ms`, `2min`; `m` is mebibytes): `#[serde(with =
/// "cleantest::duration")]` on a test-side type's `Duration` field reads it.
pub use cleantest_contract::duration;
/// Scheduled runs: `SimWorld::each_seed(200, |w| ..)` runs the steps once per seed, each run's
/// threads taking turns the seed draws, on time the scheduler moves; a failing run names its
/// seed and the schedule file that replays it.
pub use cleantest_contract::scheduled;
#[doc(hidden)]
pub use cleantest_contract::{__private, __scripted, __sim, __sut_expand, AwaitedMachine};
pub use cleantest_contract::{
    Awaited, Blocking, Bytes, Capability, Detail, Emission, Emit, Event, Invariant, Invariants, JoinMode, List, Map, Matcher, Mode, PodField, PodLayout, Scripted, SimClock, Sink, StepFuture, Sut,
    Tree,
};
/// A test's children: `w.child(name).spawn(verb)` runs a `#[verb]` in a second process joined to
/// the world; `w.fork_with(f)` forks the test process.
pub use cleantest_contract::{Child, ChildBuilder, ChildOutcome, ChildState, ChildValue, IntoPoint, Verb};
/// A test's world: `s.world()` returns a [`SimWorld`]; its [`Journal`] records every effect;
/// its [`TestId`] names everything it makes; a call it refused is a [`DeclinedCall`], and a
/// resource the program said it left behind a [`ReportedLeak`].
pub use cleantest_contract::{
    DeclinedCall, DirSync, Journal, LiveMapping, MappingBacking, RealClock, RealClockWorld, ReportedLeak, ShmView, SimMachine, SimNetwork, SimWorld, SimXdpRx, SimXdpTx, TestId,
};
/// The macros that name the traits crate, each through this crate's `__traits`, so a test crate
/// whose one dev-dependency is `cleantest` uses them.
pub use cleantest_macros::{
    __invariants_via_cleantest as invariants, __isolated_test_via_cleantest as isolated_test, __sut_via_cleantest as sut, __verb_via_cleantest as verb, PodFieldsViaCleantest as PodFields,
    ReportViaCleantest as Report,
};
pub use cleantest_macros::{each_file, sim_test};

#[doc(hidden)]
pub use self::scenario::TestWorldExt;
pub use self::{
    alloc_count::{AllocCounter, Allocs, CountingAlloc, SimWorldExt},
    clock::{Drive, Sim, SimTask, SyncDrive},
    failure::{Failure, FailureKind},
    fluent::{Expect, Expectation, IntoExpectation, Operand, Ref, expect, m},
    ledger::skip,
    poll::{DEFAULT_EVERY, MAX_SAMPLES, PolledCheck, Probe, expect_consistently, expect_eventually},
    rows::table,
    scenario::{AsyncStepFn, CodeSteps, Loads, RealClockScenario, Run, Runs, Scenario, Scheduled, ScheduledExt, StepFn, SutExt},
    size::Size,
};
