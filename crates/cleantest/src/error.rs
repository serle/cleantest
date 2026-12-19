//! The runner's refusals: why a scenario does not load or start, and why a value does not match.

use cleantest_contract::{
    __private::{DurationError, typestate::WalkError},
    WorldError,
};
use thiserror::Error;

/// Why a scenario, a step or an expected value is refused. Each variant's text is the line the
/// failure report prints, so the text is the contract the tests pin.
#[derive(Debug, Error)]
pub(crate) enum Error {
    /// The scenario's text is not YAML, or a value does not deserialize.
    #[error("{0}")]
    Yaml(#[from] serde_yaml_ng::Error),
    /// The world's declaration is refused.
    #[error("{0}")]
    WorldDecl(#[from] WorldError),
    /// A typestate SUT's walk refuses a step in the state it reaches.
    #[error("{0}")]
    Walk(#[from] WalkError),
    /// A duration is not written in the duration grammar.
    #[error("{0}")]
    Duration(#[from] DurationError),
    /// The document's shape: a key that is unknown, misplaced or reserved.
    #[error("{0}")]
    Document(String),
    /// A refusal found when a run starts, before its first step: a start given twice, a
    /// `requires:` or `invariants:` name, an `as:` or `await:` or `$ref` that names nothing.
    #[error("{0}")]
    Start(String),
    /// A step: its verb, its argument, its name, or the SUT that takes it.
    #[error("{0}")]
    Step(String),
    /// A `$ref` or a path into a value.
    #[error("{0}")]
    Ref(String),
    /// An operator or a matcher in an expected value.
    #[error("{0}")]
    Operator(String),
    /// A value that does not match its expectation: the line that says why.
    #[error("{0}")]
    Mismatch(String),
    /// YAML that does not encode into a Pod value's bytes.
    #[cfg(feature = "zerocopy")]
    #[error("{0}")]
    Pod(String),
    /// The `world:` keys and the world's start.
    #[error("{0}")]
    World(String),
    /// The scenario's clock: its keys and the durations it waits.
    #[error("{0}")]
    Clock(String),
    /// A `generate:` block.
    #[error("{0}")]
    Generate(String),
    /// A model the steps also run against (`.against`).
    #[error("{0}")]
    Model(String),
    /// A refusal, prefixed by where in the scenario it was found.
    #[error("{at}: {source}")]
    At {
        /// Where: `steps[2]`, `checks.total`, …
        at: String,
        /// The refusal found there.
        source: Box<Error>,
    },
}

impl Error {
    /// Returns this refusal prefixed by where it was found (`steps[2]: …`).
    pub(crate) fn at(self, at: impl Into<String>) -> Self {
        Self::At {
            at: at.into(),
            source: Box::new(self),
        }
    }
}
