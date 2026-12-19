//! The one handle of a child, [`Child`], whatever its state, and whichever kind of process it is:
//! one of the machine's own kernel, or, where a seeded run started it, one inside the run.

use core::fmt;
use std::{os::fd::OwnedFd, string::String, sync::Arc, vec::Vec};

#[cfg(test)]
use cleantest_process::clock_block::SlotState;
use cleantest_process::{RingFile, clock_block::SlotWord, ring::Consumer};
use cleantest_report::{Report, Sink};
use worldports::{Pid, Signal};

use super::{ChildOutcome, ChildValue, IntoPoint, handle::RealChild, resident::Resident};
use crate::SimWorld;

/// A child's state now: `running`, `parked: { point: .. }`, `exited`, `panicked` or
/// `signalled`.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ChildState {
    /// It runs.
    Running,
    /// A thread of it is parked at a point.
    Parked {
        /// The point.
        point: String,
    },
    /// Its verb returned and it exited.
    Exited,
    /// Its verb panicked.
    Panicked,
    /// A signal ended it.
    Signalled,
}

impl Report for ChildState {
    fn report(&self, out: Sink<'_>) {
        match self {
            Self::Running => out.word("running"),
            Self::Parked { point } => out.map(|m| {
                m.entry("parked", &Parked { point });
            }),
            Self::Exited => out.word("exited"),
            Self::Panicked => out.word("panicked"),
            Self::Signalled => out.word("signalled"),
        }
    }
}

/// A parked state's one field, reported as a map.
struct Parked<'a> {
    point: &'a str,
}

impl Report for Parked<'_> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("point", self.point);
        });
    }
}

/// A child of the test: one handle whatever its state.
///
/// In a free-running test the child is a real process; in a seeded run it is a process inside
/// the run, whose threads the seed orders with the test's. Every method means the same in both.
///
/// A call that does not fit the child's state fails the test naming it; `kill()` and `signal()`
/// on an ended child do nothing. Dropping the handle reaps an ended child and kills one still
/// running.
pub struct Child(Kind);

enum Kind {
    Real(RealChild),
    Resident(Arc<Resident>),
}

impl fmt::Debug for Child {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match &self.0 {
            Kind::Real(c) => c.name(),
            Kind::Resident(r) => r.name(),
        };
        f.debug_struct("Child").field("name", &name).field("pid", &self.pid()).finish_non_exhaustive()
    }
}

impl From<RealChild> for Child {
    fn from(child: RealChild) -> Self {
        Self(Kind::Real(child))
    }
}

impl From<Arc<Resident>> for Child {
    fn from(resident: Arc<Resident>) -> Self {
        Self(Kind::Resident(resident))
    }
}

impl Child {
    /// The handle of a child the world started (a fork), its ring already made.
    pub(crate) fn adopt(world: SimWorld, name: String, pid: Pid, pidfd: OwnedFd, slot: usize, word: SlotWord, ring: RingFile<Consumer>) -> Self {
        RealChild::adopt(world, name, pid, pidfd, slot, word, ring).into()
    }
    /// Waits until the child is parked at `point`; fails the test if it ends first.
    #[track_caller]
    pub(super) fn until_parked(&self, point: &str) {
        match &self.0 {
            Kind::Real(c) => c.until_parked(point),
            Kind::Resident(r) => r.until_parked(point),
        }
    }
    /// Blocks until the child ends, and returns how.
    ///
    /// # Panics
    ///
    /// When the child is parked at a point (release or kill it first), when it exited without
    /// writing an outcome (its entry matched no test), or when its world's end checks failed.
    #[track_caller]
    pub fn wait(&self) -> ChildOutcome {
        match &self.0 {
            Kind::Real(c) => c.wait(),
            Kind::Resident(r) => r.wait(),
        }
    }
    /// Returns the value the child's verb returned.
    ///
    /// # Panics
    ///
    /// As [`Child::wait`], and when the child did not exit with a value (it panicked or was
    /// killed).
    #[track_caller]
    pub fn value(&self) -> ChildValue {
        match &self.0 {
            Kind::Real(c) => c.value(),
            Kind::Resident(r) => match r.wait() {
                ChildOutcome::Exited(v) => v,
                other => panic!("`child.value()` on `{}`, which did not exit with a value: {other:?}", r.name()),
            },
        }
    }
    /// Returns the child's PID, as the world's calls name it (`w.os().pidfd_open(c.pid())`) and
    /// as the child's own `getpid()` reports it.
    pub fn pid(&self) -> Pid {
        match &self.0 {
            Kind::Real(c) => c.pid(),
            Kind::Resident(r) => r.pid(),
        }
    }
    /// Returns the child's state now.
    pub fn state(&self) -> ChildState {
        match &self.0 {
            Kind::Real(c) => c.state(),
            Kind::Resident(r) => r.state(),
        }
    }
    /// Kills the child with `SIGKILL`; nothing on an ended child.
    pub fn kill(&self) {
        self.signal(Signal::KILL);
    }
    /// Sends the child `signal`; nothing on an ended child.
    ///
    /// # Panics
    ///
    /// For a stop signal: a stopped participant would hold every advance.
    #[track_caller]
    pub fn signal(&self, signal: Signal) {
        match &self.0 {
            Kind::Real(c) => c.signal(signal),
            Kind::Resident(r) => r.signal(signal),
        }
    }
    /// Releases every thread of the child parked at a point. When the child was armed again while
    /// parked (`c.park_at(..)`), returns once it parks there.
    ///
    /// # Panics
    ///
    /// When the child has ended or is not parked, or, re-armed, when it ends before parking
    /// again.
    #[track_caller]
    pub fn release(&self) {
        match &self.0 {
            Kind::Real(c) => c.release(),
            Kind::Resident(r) => r.release(),
        }
    }
    /// Arms the running child to park at its next arrival at `point`.
    ///
    /// # Panics
    ///
    /// When the child has ended, when `point` is unknown, or at the child's 65,536th arming.
    #[track_caller]
    pub fn park_at(&self, point: impl IntoPoint) {
        match &self.0 {
            Kind::Real(c) => c.park_at(point.into_point()),
            Kind::Resident(r) => r.arm("park_at", point.into_point(), 1),
        }
    }
    /// Arms the running child to park at its `n`th arrival at `point` from now.
    ///
    /// # Panics
    ///
    /// When the child has ended, when `point` is unknown, or at the child's 65,536th arming.
    #[track_caller]
    pub fn park_at_nth(&self, point: impl IntoPoint, n: u16) {
        match &self.0 {
            Kind::Real(c) => c.park_at_nth(point.into_point(), n),
            Kind::Resident(r) => r.arm("park_at_nth", point.into_point(), n),
        }
    }
    /// The slot of a real child and the state of its word.
    #[cfg(test)]
    pub(crate) fn slot_now(&self) -> (usize, SlotState) {
        match &self.0 {
            Kind::Real(c) => c.slot_now(),
            Kind::Resident(r) => panic!("`{}` lives in the run: it has no slot", r.name()),
        }
    }
    /// The calls the child's main thread made, by identity, in order (the crash sweep's
    /// recording).
    pub(crate) fn calls(&self) -> Vec<String> {
        match &self.0 {
            Kind::Real(c) => c.calls(),
            Kind::Resident(r) => r.calls(),
        }
    }
    /// The first call at which the sweep's run diverged from its recording (from 1), if it did.
    pub(crate) fn diverged(&self) -> Option<u64> {
        match &self.0 {
            Kind::Real(c) => c.diverged(),
            Kind::Resident(_) => None,
        }
    }
    /// The point the child was killed at by its own arming, if it was.
    pub(crate) fn killed_at(&self) -> Option<String> {
        match &self.0 {
            Kind::Real(c) => c.killed_at(),
            Kind::Resident(r) => r.killed_at(),
        }
    }
}

impl Drop for Child {
    fn drop(&mut self) {
        if let Kind::Resident(r) = &self.0 {
            r.reap_or_kill();
        }
    }
}
