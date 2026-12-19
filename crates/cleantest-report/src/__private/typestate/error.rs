//! `WalkError`: why a script's step cannot run in the state the value is in, at load (the walk)
//! or as the run goes (`here`).

use alloc::{
    string::{String, ToString},
    vec::Vec,
};

use thiserror::Error;

use super::ArgError;

/// Why a script's step cannot run in the state the value is in: found by the walk at load, or
/// by the machine's check as the run goes.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum WalkError {
    /// The value is gone: a refused verb consumed it.
    #[error("the value is gone: the refused `{by}` consumed it, so `{verb}` cannot run (the run left the scripted path)")]
    ConsumedBy {
        /// The verb whose refusal consumed it.
        by: String,
        /// The step's verb.
        verb: String,
    },
    /// The value is gone: a verb took it.
    #[error("the value is gone: `{by}` took it, so `{verb}` cannot run")]
    TakenBy {
        /// The verb that took it.
        by: String,
        /// The step's verb.
        verb: String,
    },
    /// The value is gone, and nothing says how.
    #[error("the value is gone")]
    Gone,
    /// The state has a method of the verb's name that cannot be a verb, for the reason given.
    #[error("in state {state}, {why}")]
    NoVerb {
        /// The state.
        state: &'static str,
        /// Why the method is not a verb.
        why: &'static str,
    },
    /// The run left the scripted path: an earlier step's outcome differed from the script.
    #[error(
        "`{verb}` is not a verb of state {state}, where the run left the value (an earlier step's outcome differed from the script); it is a verb of {}",
        with.join(", ")
    )]
    LeftPath {
        /// The step's verb.
        verb: String,
        /// The state the value is in.
        state: &'static str,
        /// The states that have the verb.
        with: Vec<&'static str>,
    },
    /// The step's argument does not read as the verb's parameters.
    #[error("in state {state}: {error}")]
    Arg {
        /// The state the value is in.
        state: &'static str,
        /// serde's reason.
        error: ArgError,
    },
    /// A verb returns a declared state through a name `#[sut]` cannot see (an alias), so the
    /// step would end the value instead of moving it.
    #[error(
        "`{verb}` of state {state} returns `{output}`, which holds the declared state {holds}, through a name #[sut] cannot see: write the state's type in full (`-> {written}`), so the step is a transition"
    )]
    HiddenState {
        /// The verb.
        verb: &'static str,
        /// The state it is a verb of.
        state: &'static str,
        /// Its return type, as written.
        output: &'static str,
        /// The declared state the return type holds.
        holds: &'static str,
        /// The return type, each path cut to its last segment.
        written: String,
    },
    /// An expectation's `state:` names no state of the typestate.
    #[error("{entry}: `state: {want}` is not a state of this typestate; its states are {}, and Gone", states.join(", "))]
    NoSuchState {
        /// The expectation (`` `expect:` `` or `at steps[3] (checkpoint)`).
        entry: String,
        /// The state it names.
        want: String,
        /// The typestate's states.
        states: &'static [&'static str],
    },
    /// An expectation's `state:` is one no path of the script reaches.
    #[error("{entry}: `state: {want}`, but {when} {}; the check can never pass", reached.join(", or "))]
    NeverReached {
        /// The expectation.
        entry: String,
        /// The state it names.
        want: String,
        /// When it is checked: "the script ends" or "the script is".
        when: &'static str,
        /// Where each path is instead, and how it got there.
        reached: Vec<String>,
    },
    /// No path takes the step: why not, on each path.
    #[error("{}", paths_text(.0))]
    NoPath(Vec<WalkError>),
    /// A step after the value is gone.
    #[error("at steps[{at}] `{verb}`: the value is gone: {why}, so no step can follow")]
    AfterGone {
        /// The step's index.
        at: usize,
        /// Its verb.
        verb: String,
        /// How the value went.
        why: String,
    },
    /// The state reached has a method of the verb's name that cannot be a verb.
    #[error("at steps[{at}] `{verb}`: in state {state} (reached by {how}), {why}")]
    NoVerbAt {
        /// The step's index.
        at: usize,
        /// Its verb.
        verb: String,
        /// The state reached.
        state: &'static str,
        /// How it was reached.
        how: String,
        /// Why the method is not a verb.
        why: &'static str,
    },
    /// The state reached has no such verb.
    #[error("at steps[{at}] `{verb}`: `{verb}` is not a verb of state {state} (reached by {how}); it is a verb of {}", states_text(with))]
    NotAVerb {
        /// The step's index.
        at: usize,
        /// Its verb.
        verb: String,
        /// The state reached.
        state: &'static str,
        /// How it was reached.
        how: String,
        /// The states that have the verb.
        with: Vec<&'static str>,
    },
    /// The step's argument does not read as the verb's parameters in the state reached.
    #[error("at steps[{at}] `{verb}`, in state {state}: {error}")]
    ArgAt {
        /// The step's index.
        at: usize,
        /// Its verb.
        verb: String,
        /// The state reached.
        state: &'static str,
        /// serde's reason.
        error: ArgError,
    },
    /// An `async fn` verb of a typestate that is not awaited.
    #[error("at steps[{at}] `{verb}`: `{verb}` is an `async fn`, and this typestate is not awaited: add `awaited` to the struct's `#[sut(states ..)]`")]
    NotAwaited {
        /// The step's index.
        at: usize,
        /// Its verb.
        verb: String,
    },
    /// `expect_error:` on a verb that returns no `Result`.
    #[error("at steps[{at}] `{verb}`: `expect_error:` on a verb that cannot be refused (`{verb}` of state {state} returns no `Result`)")]
    NotRefusable {
        /// The step's index.
        at: usize,
        /// Its verb.
        verb: String,
        /// The state reached.
        state: &'static str,
    },
}

/// Each path's reason, in order.
fn paths_text(each: &[WalkError]) -> String {
    each.iter().map(ToString::to_string).collect::<Vec<_>>().join("; and on the other path, ")
}

/// The states that have a verb, or "no state".
fn states_text(with: &[&str]) -> String {
    if with.is_empty() { String::from("no state") } else { with.join(", ") }
}
