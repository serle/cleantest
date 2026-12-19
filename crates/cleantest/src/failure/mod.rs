//! A failed run (`Failure`) and its class (`FailureKind`).

use cleantest_contract::{__private::RunnerWorld, Report, SimWorld, Sink};
use thiserror::Error;

mod build;
mod report;

pub(crate) use self::report::{Subject, binary_id, fail_test, render, render_full, render_with, reproduce};

/// A failed run. `Display` is the failure report a failing test prints.
#[derive(Debug, Error)]
#[error("{report}")]
pub struct Failure {
    pub(super) kind: FailureKind,
    pub(super) report: String,
    /// Each difference, in the order the run found it, with its class: what a generated
    /// batch's signature is taken from.
    pub(crate) lines: Vec<(FailureKind, String)>,
    /// The failing scenario's world, closed when the failure drops: kept as evidence when the
    /// test is failing then, removed when a test took the failure (`try_run`) and passed.
    pub(super) world: Option<WorldKeep>,
}

/// A failing scenario's world, waiting for its evidence to be kept or removed.
#[derive(Debug)]
pub(crate) struct WorldKeep(SimWorld);
impl WorldKeep {
    pub(crate) fn new(w: SimWorld) -> Self {
        w.hold();
        Self(w)
    }
}
impl Drop for WorldKeep {
    fn drop(&mut self) {
        self.0.release();
    }
}

impl Failure {
    /// Returns the class of the failure (the first one, when there are several).
    #[must_use]
    pub fn kind(&self) -> FailureKind {
        self.kind
    }
    /// The report as written so far.
    #[cfg(feature = "generate")]
    pub(crate) fn report_text(&self) -> &str {
        &self.report
    }
    /// This failure told with `report`, keeping the world of `keep` instead of its own (a
    /// generated batch keeps the evidence of its saved file's replay, the one a reader needs).
    #[cfg(feature = "generate")]
    pub(crate) fn retold(mut self, report: String, keep: Option<Self>) -> Self {
        self.report = report;
        if let Some(mut k) = keep {
            self.world = k.world.take();
        }
        self
    }
}

/// A failure reports as `{ kind: Mismatch, report: "…" }`, so a test of the runner checks one
/// with the runner's own matchers.
impl Report for Failure {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.pair("kind", &self.kind);
            m.pair("report", self.report.as_str());
        });
    }
}

/// The class of a [`Failure`]. Reports as its bare variant name (`Mismatch`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum FailureKind {
    /// The scenario did not load.
    Load,
    /// A value differs from its expectation.
    Mismatch,
    /// A step was refused and no `expect_error:` expected it.
    Refused,
    /// An `expect_error:` step succeeded.
    NotRefused,
    /// A named invariant broke.
    Invariant,
    /// Something the scenario wrote was never checked: a step not performed, `expect:` or a
    /// declared check never compared, a table with no rows.
    Unchecked,
    /// The SUT and a model of `.against` disagree on a step's refusal, its output or the state.
    Disagrees,
    /// A coverage label failed its `cover:` rule: a goal a generated batch never met, a
    /// `cover.never` label emitted, or a label the type does not declare.
    Coverage,
}

impl Report for FailureKind {
    fn report(&self, out: Sink<'_>) {
        out.word(match self {
            Self::Load => "Load",
            Self::Mismatch => "Mismatch",
            Self::Refused => "Refused",
            Self::NotRefused => "NotRefused",
            Self::Invariant => "Invariant",
            Self::Unchecked => "Unchecked",
            Self::Disagrees => "Disagrees",
            Self::Coverage => "Coverage",
        });
    }
}
