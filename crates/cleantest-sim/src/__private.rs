//! What the macros' expansions and the runner name of the test world: hidden, with no semver
//! promise. `cleantest-contract` re-exports every item as its own `__private`.

use core::any::Any;
use std::{string::String, vec::Vec};

use cleantest_report::{__private::Tie, Scripted};
use worldports::Timestamp;

use crate::{
    Child, ChildBuilder, Journal, SimClock, SimWorld, TestId, Verb, WorldError,
    sched::run,
    scheduled::{self, RunReport, RunSettings, Sweep},
    several::{self, ClusterDecl, SimCluster, last_words},
};

/// The isolated tests' link section, as `#[isolated_test]`'s expansion names it.
#[cfg(feature = "sites")]
pub use linkme;
/// What `catalogue!`'s expansion names: a row, its conditions, and the errnos.
pub mod catalogue {
    pub use crate::catalogue::rows;
    pub use crate::catalogue::{Class, Cond, Need, Row, errno};
}
/// Isolated tests: the table `#[isolated_test]` links each into, the call its expansion makes,
/// and the check `cleantest`'s constructor asks before it starts the fork server.
#[cfg(feature = "sites")]
pub mod isolated {
    pub use cleantest_process::isolated::{Entry, TESTS, run, run_relay_failing, run_unanswered, wants_server};

    use crate::{RunnerWorld, SimWorld};

    /// Returns the entry of the isolated test libtest names `name`, whose body is `body`: after
    /// the body, every scenario end parked on its thread is settled.
    #[must_use]
    pub const fn entry(name: &'static str, body: fn()) -> Entry {
        Entry::new(name, body, settle_parked)
    }

    /// The epilogue of an isolated test's body.
    fn settle_parked() {
        <SimWorld as RunnerWorld>::settle_parked();
    }
}
pub use crate::RunnerWorld;
/// The calling thread's depth in world calls, which `cleantest::CountingAlloc` reads: a world
/// call holds a [`WorldCall`], and a callback into SUT code runs through [`sut_callback`].
pub use crate::alloc_depth::{WorldCall, sut_callback, world_depth};
/// A site's catalogue entry in the linked tables, as the load reads it for `expect_sites:`.
pub use crate::points::site_entry;
/// The runner's calls on a test world.
#[cfg(feature = "sites")]
pub use crate::provider::PROVIDERS;
pub use crate::provider::{hand_over, host_path, probe, probe_crate, probe_names, rows};
pub use crate::test_id::exact_test;
pub use crate::verb_test_name;
/// The fork server `cleantest`'s constructor starts (`enable!`).
pub use forkserver;
/// A `#[verb]`'s hidden test: in a child, joins the world, runs the verb and ends the process.
pub fn verb_entry<V: Verb>() {
    crate::verb_entry::<V>();
}
/// Arms the crash sweep's kill on `child`: it dies at its main thread's `nth` arrival at
/// `point`, if its arrivals so far are `expect`.
pub fn kill_at<'w>(child: ChildBuilder<'w>, point: &str, nth: u64, expect: Vec<String>) -> ChildBuilder<'w> {
    child.kill_at_recorded(point, nth, expect)
}
/// Returns the calls `child`'s main thread made, by identity, in order: the crash sweep's
/// recording.
#[must_use]
pub fn child_calls(child: &Child) -> Vec<String> {
    child.calls()
}
/// Returns the first call at which the sweep's run of `child` diverged from its recording (from
/// 1), if it did.
#[must_use]
pub fn child_diverged(child: &Child) -> Option<u64> {
    child.diverged()
}
/// Returns the point `child` was killed at by its own arming, if it was.
#[must_use]
pub fn child_killed_at(child: &Child) -> Option<String> {
    child.killed_at()
}
/// Returns whether the calling thread is a thread of a scheduled run: `Sim::run_in` idles in
/// the scheduler there.
#[must_use]
pub fn on_scheduled_run() -> bool {
    run::scheduled()
}
/// Returns the test whose sweep the calling thread's run is one of.
///
/// It is the test's name, or the sweep's place in the source where the name is not known. The sweep
/// reports that run's failure, with the line that replays it.
#[must_use]
pub fn swept_test() -> Option<String> {
    run::swept()
}
/// Returns whether a sweep prints what the calling thread panics with: the thread runs its steps, or
/// a program of its machines.
#[must_use]
pub fn sweep_prints() -> bool {
    run::swept().is_some() && (run::in_steps() || last_words::listens())
}
/// Makes one scheduled run of `body` over the machines of those names, which `body` joins to it
/// ([`SimCluster::attach`]).
pub fn run_one(settings: &RunSettings, machines: &[String], body: impl FnOnce() + Send + 'static) -> RunReport {
    scheduled::run_one(settings, machines, None, 0, &[], body)
}
/// A sweep over machines that answers why they are refused.
///
/// # Errors
///
/// The refusal of the declaration.
#[track_caller]
pub fn try_sweep(sweep: &Sweep, declare: impl Fn() -> ClusterDecl, steps: fn(SimCluster)) -> Result<(), WorldError> {
    several::try_sweep(sweep, declare, steps)
}
pub use crate::scheduled::name_command;
/// Waits, as a scheduled run's thread, until `ready` answers `true` or `deadline` comes on
/// `clock`: the `Sim` executor's idle. Returns `ready`'s last answer.
///
/// # Panics
///
/// On a thread no scheduled run started.
pub fn executor_idle(clock: &SimClock, deadline: Timestamp, ready: &dyn Fn() -> bool) -> bool {
    run::block_until(clock.run_time(deadline), "sim.idle", ready)
}
/// Tells a scheduled run that a task of a `Sim` executor was woken: its idle looks again.
pub fn executor_woken() {
    run::nudge();
}
/// Returns the identity of test `name`, for its `case` (a scenario file), in this test binary.
#[must_use]
pub fn test_id(name: &str, case: Option<&str>) -> TestId {
    TestId::new(name, case)
}
/// Returns whether `a` and `b` are one world's journal.
#[must_use]
pub fn is_same_journal(a: &Journal, b: &Journal) -> bool {
    a.is_same(b)
}
/// Returns, when `tie` is a region a test world's `Shm` mapped, whether `world` holds it: a start
/// holding a region of another world is refused as one holding that world is.
#[must_use]
pub fn region_held(tie: &dyn Any, world: Option<&SimWorld>) -> Option<bool> {
    let addr = crate::region_tie(tie)?;
    Some(world.is_some_and(|w| w.holds_region(addr)))
}
/// Returns how many times a call labelled with the site named `name` was made, for
/// `expect_sites:`, which names a site by its text.
#[must_use]
pub fn site_hits(journal: &Journal, name: &str) -> u64 {
    journal.site_hits(name)
}
pub use crate::{
    ANSWERED_LATER, HOST_KEYS, HostDecl, KEYS, LATER_CAPABILITIES, LATER_ENV, LATER_HOST_KEYS, LATER_WORLD_SUBKEYS, WorldDecl, is_answered_later, later_env, later_world_subkey, reserved_capability,
    with_host_root,
};
/// The production world, as the code `#[sut]` and `#[sut(states ..)]` write for a test build
/// names it.
pub use worldports_host::Host;
/// A world typestate's test-world instance at a listed kind.
///
/// For the production-world instance (`AnyPipe<Anon, Host>`), the instance its scenarios
/// drive: `#[sut(states .., kinds(..))]` writes it in a test build, so `AnyPipe::<Anon>::scenario(..)` runs in the test world with
/// no placeholder for the world.
pub trait TestWorldOf {
    /// The instance a scenario drives.
    type Sim: Scripted;
}
/// The worlds a value holds: `#[derive(Report)]` writes it, in a test build, for a struct
/// generic over its world (each field of type `W`, and each field whose type is generic over
/// `W` and holds worlds itself).
///
/// A start built in another world than the scenario's is
/// refused through it.
#[diagnostic::on_unimplemented(
    message = "`#[sut]` finds no world in `{Self}`: a world SUT's start built in another world could not be refused",
    label = "holds no world `#[sut]` can find",
    note = "`#[derive(Report)]` finds the fields that hold the world; a type whose `Report` is written by hand names its world field, `#[sut(world = w)]`, whose type is `W`, a part's resource, or a type that derives `Report` and holds the world"
)]
pub trait WorldTie {
    /// Returns the worlds the value holds, each as `&SimWorld`.
    fn __tie(&self) -> Vec<&dyn Any>;
}
impl WorldTie for SimWorld {
    fn __tie(&self) -> Vec<&dyn Any> {
        Vec::from([self as &dyn Any])
    }
}
/// The [`Tie`] probe's answer when the value's type implements [`WorldTie`].
pub trait ViaTie<'a> {
    /// Returns the worlds the value holds.
    fn worlds(&self) -> Vec<&'a dyn Any>;
}
impl<'a, T: WorldTie> ViaTie<'a> for &Tie<'a, T> {
    fn worlds(&self) -> Vec<&'a dyn Any> {
        self.0.__tie()
    }
}
