//! `RunnerWorld`: what the runner calls on a test world, sealed and out of the public API.

use std::{boxed::Box, string::String, vec::Vec};

use super::{DeclinedCall, SimWorld, TestId, WorldDecl, WorldError};
use crate::SimClock;
use cleantest_report::Report;

/// The runner's calls on a test world: building it, reading what it found, and closing it.
///
/// Sealed: only [`SimWorld`] implements it, and only cleantest's runner calls it. A test author
/// never names it; `SimWorld`'s own methods are the public surface.
pub trait RunnerWorld: sealed::Sealed + Sized {
    /// Marks the start (`true`) or end (`false`) of a `#[sim_test]` on this thread.
    fn set_in_sim(on: bool);
    /// Builds the world `decl` declares, on `clock`, for test `id`.
    ///
    /// # Errors
    ///
    /// Returns a [`WorldError`] when a part refuses a declaration (naming its key), or when the
    /// world's directory cannot be made.
    fn build(decl: WorldDecl, clock: SimClock, id: TestId) -> Result<Self, WorldError>;
    /// Takes the declined calls a scenario may take: those the host model may come to answer
    /// stay, and fail the test at the world's end.
    fn take_takeable(&self) -> Vec<DeclinedCall>;
    /// Returns the declined calls the host model may come to answer, as their messages: no door
    /// takes them.
    fn answered_later(&self) -> Vec<String>;
    /// Returns how many declined calls wait to be taken.
    fn declined_count(&self) -> usize;
    /// Marks the world as a scenario's.
    fn mark_scenario(&self);
    /// Returns whether `self` and `other` are one world (clones of it).
    fn is_same(&self, other: &Self) -> bool;
    /// Returns the world's clock, borrowed (the runner's polled checks hold it).
    fn sim_clock(&self) -> &SimClock;
    /// Returns which of its test's worlds this is: the first is 0.
    fn ordinal(&self) -> u32;
    /// Returns where the evidence goes, as a report shows it.
    fn kept_shown(&self) -> String;
    /// Returns whether the world made its directory (a test that touched no file did not):
    /// under Miri, whose isolation refuses file calls, only such a world needs
    /// `-Zmiri-disable-isolation`.
    fn has_dir(&self) -> bool;
    /// Returns the journal's last `n` lines and how many there are, for a failure report.
    fn excerpt(&self, n: usize) -> (Vec<String>, usize);
    /// Returns what the world found wrong at its end, once: a declared fault that never fired,
    /// and every declined call no test took.
    fn end_checks(&self) -> Vec<String>;
    /// Holds the world for a failure: its closing waits for [`RunnerWorld::release`].
    fn hold(&self);
    /// Releases a failure's hold: the last one closes the world, kept if the test is failing
    /// then.
    fn release(&self);
    /// Closes the world: keeps its directory as evidence (`keep`, or a failure the world saw) or
    /// removes it. Once; later outside calls are declined and written to the evidence.
    fn finalise(&self, keep: bool);
    /// Runs `f` with this world as the one a world SUT's `Deserialize` builds in; returns `f`'s
    /// result and `in_world`'s refusal, if it refused. A panic in `f` fails the world, so its
    /// evidence is kept.
    fn building<R>(&self, f: impl FnOnce() -> R) -> (R, Option<Box<dyn Report>>);
    /// Returns the world a runner is building a SUT in on this thread, if any.
    fn building_now() -> Option<Self>;
    /// Records that `in_world` refused: the runner reports `why` as the start's refusal.
    fn refuse_start(why: Box<dyn Report>);
    /// Returns how many handles of the world are alive, this one included.
    fn handles(&self) -> usize;
    /// Parks `end` on this thread: the end of a scenario dropped while the world it handed out
    /// is still held (`Scenario::from_yaml(..).world()` in one statement). `end` owns the world's
    /// owner handle, so the world stays open until it runs: at the drop of the world's last
    /// other handle on this thread, at the run's epilogue ([`RunnerWorld::settle_parked`]), or
    /// at the thread's end. A forked child never runs an entry it inherited.
    fn park_end(&self, end: Box<dyn FnOnce()>);
    /// The run's epilogue on this thread: runs every scenario end parked here, before the
    /// test's outcome is decided.
    ///
    /// # Panics
    ///
    /// When a parked end fails, or its world was still held by another handle (the cause is
    /// named; the world is closed all the same).
    fn settle_parked();
}

mod sealed {
    /// Only cleantest's test world is a [`super::RunnerWorld`].
    pub trait Sealed {}
    impl Sealed for super::SimWorld {}
}
