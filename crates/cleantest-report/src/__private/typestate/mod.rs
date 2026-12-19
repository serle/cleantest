//! Typestates as data: what `#[sut(states = …)]` on a struct and `#[sut]` on its impl
//! blocks expand to.
//!
//! Not public API: a SUT author writes the attributes, and implements
//! [`GiveBack`](crate::GiveBack) for an error that hands the value back.
//!
//! The struct's attribute writes the machine (`AnyProbe`): an enum of the value in each
//! combination of its parameters' declared values. Each `#[sut]` block writes [`StateBlock`]
//! and [`VerbBlock`] for its pattern, the self type's arguments with a bit set for each one the
//! block leaves generic (`MASK`). The machine finds each combination's blocks through autoref: a
//! combination no block covers has no verbs, so a script that uses one fails at load, naming the
//! state. No macro sees another's item: they meet through these traits.

use alloc::{boxed::Box, format, string::String, vec::Vec};
use core::{future::Future, pin::Pin};

use serde::de::{self, DeserializeOwned};

use crate::{Emit, Report};

pub use crate::__private::step_args::{Arg, ArgError};

mod blocks;
mod error;
mod probes;
mod report;
mod verbs;
mod walk;

pub use self::blocks::{Absent, AwaitedMachine, Fns, Holds, NoBlock, Pick, Present, StateBlock, VerbBlock, ViaBlock};
pub use self::error::WalkError;
pub use self::probes::{Back, GiveBackElsewhere, HandsBackHere, InvOf, NoInv, NoRefusal, NoStart, NotElsewhere, Start, ViaConsumed, ViaGiveBack, ViaInv, ViaStart};
pub use self::report::{Gone, Refused, report_flat, report_gone};
pub use self::verbs::{ErrShape, OkShape, VerbInfo, VerbStep, info_of, not_a_verb, verb_names, verb_params};
pub use self::walk::{EXPECT_AT_END, WalkCursor, WalkStep, drawable, walk};

/// The machine `#[sut(states = …)]` writes: the value in any declared state.
pub trait Machine: Sized + 'static {
    /// The declared states' names, in order: the first is the start.
    const NAMES: &'static [&'static str];
    /// Returns the declared states' types, by `type_name`.
    fn type_names() -> Vec<&'static str>;
    /// Returns the index of the current state; `None` once the value is gone.
    fn state(&self) -> Option<usize>;
    /// Returns how the value went: the verb that took it, and whether it was refused.
    fn gone(&self) -> Option<(&str, bool)>;
    /// Returns the verbs of state `i`: its own block's, then each shared block's.
    fn table(i: usize) -> Vec<VerbInfo>;
    /// Checks that `arg` reads as `verb`'s arguments in state `i`; `None` when it has no such verb.
    fn check_in(i: usize, verb: &str, arg: &Arg) -> Option<Result<(), ArgError>>;
    /// Whether the machine's steps are awaited (its struct says `awaited`).
    const AWAITED: bool;
    /// Returns the machine with its value gone as `g` says.
    fn gone_by(g: Gone) -> Self;
}

/// `M` has the state `T` (a combination of the values `#[sut(states ..)]` lists), at index
/// `INDEX`.
#[diagnostic::on_unimplemented(
    message = "`{T}` is not one of the states of `{Self}`",
    label = "a `#[sut]` block of this state moves the value to a state outside the combinations",
    note = "add its values to the struct's `#[sut(states ..)]`, or remove the verb's `#[verb]`"
)]
pub trait Declares<T>: From<T> {
    /// Its index in the declared list.
    const INDEX: usize;
}

/// What a verb did with the value.
pub enum Next<M, S> {
    /// Performed: the machine is now this (the same state, or the next).
    Moved(M),
    /// Refused, the value kept or handed back.
    Refused(M, Box<dyn Report>),
    /// Refused, and the value is gone with the verb.
    Consumed(Box<dyn Report>),
    /// Performed, and the value is gone: the verb returned no state.
    Ended,
    /// Not a verb of this block: the value, back.
    NotHere(S),
}

/// A step's future, from a block.
pub type NextFuture<'a, M, S> = Pin<Box<dyn Future<Output = Next<M, S>> + 'a>>;

/// Checks, as the run goes, that `step` can run in the state the value is in: the path the walk
/// checked holds unless an earlier step left it (succeeded where the script expected a refusal,
/// or the reverse).
///
/// # Errors
///
/// Returns a [`WalkError`] when the value is gone, the state has no such verb, or the argument
/// does not read as the verb's.
pub fn here<M: Machine>(m: &M, step: &VerbStep<M>) -> Result<(), WalkError> {
    let verb = || step.verb.clone();
    let i = match (m.state(), m.gone()) {
        (Some(i), _) => i,
        (None, Some((by, true))) => return Err(WalkError::ConsumedBy { by: by.into(), verb: verb() }),
        (None, Some((by, false))) => return Err(WalkError::TakenBy { by: by.into(), verb: verb() }),
        (None, None) => return Err(WalkError::Gone),
    };
    let state = M::NAMES[i];
    match M::check_in(i, &step.verb, &step.arg) {
        None => {
            if let Some(why) = info_of(&M::table(i), &step.verb).and_then(|v| v.why) {
                return Err(WalkError::NoVerb { state, why });
            }
            let with = (0..M::NAMES.len()).filter(|&j| M::table(j).iter().any(|v| v.name == step.verb)).map(|j| M::NAMES[j]).collect();
            Err(WalkError::LeftPath { verb: verb(), state, with })
        }
        Some(Err(error)) => Err(WalkError::Arg { state, error }),
        Some(Ok(())) => Ok(()),
    }
}

/// Returns a type's name as its author writes it: each path cut to its last segment.
#[must_use]
pub fn short(t: &str) -> String {
    // `a::block::Block<a::kind::Anon, …>` → `Block<Anon, …>`.
    let mut out = String::new();
    let mut word = String::new();
    for c in t.chars() {
        if c.is_alphanumeric() || c == '_' || c == ':' {
            word.push(c);
        } else {
            out.push_str(word.rsplit("::").next().unwrap_or(&word));
            word.clear();
            out.push(c);
        }
    }
    out.push_str(word.rsplit("::").next().unwrap_or(&word));
    out
}

/// Reads a buffered argument as a verb's parameters, for the generated code.
///
/// # Errors
///
/// Returns an [`ArgError`], in serde's words, when the argument does not read as `T`.
pub fn read<T: DeserializeOwned>(arg: Arg) -> Result<T, ArgError> {
    T::deserialize(arg)
}

/// Returns a verb's named arguments, in its parameters' order: `arg` is a map with exactly these
/// keys. (No derived struct: serde's derive writes non-generic visitor code a release rlib would
/// keep.)
///
/// # Errors
///
/// Returns an [`ArgError`] when `arg` is not a map, lacks a key, or has a key the verb does not
/// have.
#[inline]
pub fn fields(arg: Arg, names: &[&str]) -> Result<Vec<Arg>, ArgError> {
    let Arg::Map(m) = arg else {
        return Err(de::Error::custom(format!("expected a map of {}, got {arg:?}", names.join(", "))));
    };
    let mut out: Vec<Option<Arg>> = names.iter().map(|_| None).collect();
    for (k, v) in m {
        let Arg::Str(k) = k else { return Err(de::Error::custom(format!("a key is not a name: {k:?}"))) };
        match names.iter().position(|n| *n == k) {
            Some(i) => out[i] = Some(v),
            None => return Err(de::Error::custom(format!("unknown field `{k}`, expected one of {}", names.join(", ")))),
        }
    }
    out.into_iter().zip(names).map(|(v, n)| v.ok_or_else(|| de::Error::custom(format!("missing field `{n}`")))).collect()
}

/// Returns the refusal of an argument given to a verb that takes none, for the generated code.
#[must_use]
pub fn no_argument(verb: &str, got: &Arg) -> ArgError {
    de::Error::custom(format!("`{verb}` takes no argument, got {got:?}"))
}

/// Lifts a block's `Next` to the machine's: a value no block took is the machine again.
pub fn lift<M, S>(n: Next<M, S>, wrap: fn(S) -> M) -> Next<M, M> {
    match n {
        Next::Moved(m) => Next::Moved(m),
        Next::Refused(m, e) => Next::Refused(m, e),
        Next::Consumed(e) => Next::Consumed(e),
        Next::Ended => Next::Ended,
        Next::NotHere(s) => Next::NotHere(wrap(s)),
    }
}

/// Performs a sync step on a state: each block that covers it, in turn, until one has the verb.
pub fn run_sync<S, M>(v: S, verb: &str, arg: Arg, out: &mut Emit<'_>, blocks: &[Fns<S, M>]) -> Next<M, S> {
    let mut n = Next::NotHere(v);
    for f in blocks {
        n = match n {
            Next::NotHere(v) => (f.perform)(v, verb, arg.clone(), out),
            n => return n,
        };
    }
    n
}

/// Performs a step on a state as a future: each block that covers it, in turn.
pub async fn run_async<S, M>(v: S, verb: &str, arg: Arg, out: &mut Emit<'_>, blocks: Vec<Fns<S, M>>) -> Next<M, S> {
    let mut n = Next::NotHere(v);
    for f in blocks {
        n = match n {
            Next::NotHere(v) => (f.perform_async)(v, verb, arg.clone(), &mut *out).await,
            n => return n,
        };
    }
    n
}

/// Puts the machine where the step left it, returning the step's refusal if it made one.
///
/// # Errors
///
/// Returns the verb's [`Refused`] when the verb refused, whether it kept the value or consumed
/// it.
///
/// # Panics
///
/// When the step is not a verb of the state the value is in: the walk and [`here`] refuse such
/// a step before it runs, so reaching this is the runner's error.
pub fn settle<M: Machine>(slot: &mut M, next: Next<M, M>, verb: &str) -> Result<(), Refused> {
    match next {
        Next::Moved(m) => {
            *slot = m;
            Ok(())
        }
        Next::Refused(m, e) => {
            *slot = m;
            Err(Refused(e))
        }
        Next::Consumed(e) => {
            *slot = M::gone_by(Gone { by: verb.into(), refused: true });
            Err(Refused(e))
        }
        Next::Ended => {
            *slot = M::gone_by(Gone { by: verb.into(), refused: false });
            Ok(())
        }
        // The walk and `here` refuse such a step before it runs: reaching this is the runner's
        // error, never a refusal `expect_error:` could match.
        Next::NotHere(m) => match m.state() {
            Some(i) => panic!("`{verb}` is not a verb of state {}: the step ran past the typestate's walk", M::NAMES[i]),
            None => panic!("`{verb}`: the value is gone, and the step ran past the typestate's walk"),
        },
    }
}
