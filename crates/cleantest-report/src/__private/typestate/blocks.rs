//! How a `#[sut(state)]` block covers the states of its pattern, and how the machine finds each
//! state's blocks by autoref.

use alloc::{boxed::Box, vec::Vec};
use core::{future, marker::PhantomData};

use super::{Arg, ArgError, Next, NextFuture, VerbInfo};
use crate::{Emit, Mode};

/// The verbs one `#[sut(state)]` block writes, for every state its pattern `MASK` covers.
///
/// `PART` tells apart several blocks of one pattern (`part = n`), `SUB` the verbs of the block
/// that share a method `where` clause (`1`) from the rest (`0`).
pub trait StateBlock<M, const MASK: u32, const PART: u32, const SUB: u32>: VerbBlock<MASK, PART, SUB> + Sized + 'static {
    /// `Awaited` when the block has an `async fn` verb.
    type Mode: Mode;
    /// Returns the block's verbs.
    fn verbs() -> Vec<VerbInfo>;
    /// Checks that `arg` reads as `verb`'s arguments; `None` when `verb` is not this block's.
    fn check(verb: &str, arg: &Arg) -> Option<Result<(), ArgError>>;
    /// Performs `verb` at once (a sync verb).
    fn perform(self, verb: &str, arg: Arg, out: &mut Emit<'_>) -> Next<M, Self>;
    /// Performs `verb` as a future (any verb, for an awaited machine).
    fn perform_async<'a>(self, verb: &'a str, arg: Arg, out: &'a mut Emit<'_>) -> NextFuture<'a, M, Self>;
}

/// A `#[sut(state)]` block of pattern `MASK` (part `PART`, verbs `SUB`) covers this type.
///
/// Written by the block with its own bounds and no machine, so the machine can tell a
/// combination with no block (no verbs) from a block it cannot use (a compile error, never a
/// silent miss).
pub trait VerbBlock<const MASK: u32, const PART: u32, const SUB: u32> {}

/// The struct's state parameter at position `POS` holds a value its array lists.
///
/// Every other parameter is left as it is. It is what a `#[sut]` block checks of each state its verbs move the value
/// to, and of its own self type, at the verb.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a combination of the typestate's declared values",
    label = "not one of the values the struct's `#[sut(states ..)]` or `kinds(..)` lists for this parameter",
    note = "add the value to its parameter's array in the struct's attribute (`states(..)` for a state, `kinds(..)` for a kind the scenarios script), or remove the verb's `#[verb]`"
)]
pub trait Holds<const POS: usize> {}

/// The typestate's machine is awaited: its struct says `awaited`.
#[diagnostic::on_unimplemented(
    message = "an `async fn` verb of `{Self}`, whose typestate is not awaited",
    label = "an awaited verb",
    note = "add `awaited` to the struct's `#[sut(states ..)]`: its scenarios then run with `.run().await`"
)]
pub trait AwaitedMachine {}

/// The functions of a block, or none: chosen per state where the machine names it.
pub struct Fns<S, M> {
    /// [`StateBlock::verbs`].
    pub verbs: fn() -> Vec<VerbInfo>,
    /// [`StateBlock::check`].
    pub check: fn(&str, &Arg) -> Option<Result<(), ArgError>>,
    /// [`StateBlock::perform`].
    pub perform: fn(S, &str, Arg, &mut Emit<'_>) -> Next<M, S>,
    /// [`StateBlock::perform_async`].
    pub perform_async: for<'a, 'b> fn(S, &'a str, Arg, &'a mut Emit<'b>) -> NextFuture<'a, M, S>,
}
/// The selector of a block of pattern `MASK` for state `S` of machine `M`.
pub struct Pick<S, M, const MASK: u32, const PART: u32, const SUB: u32>(PhantomData<fn() -> (S, M)>);
impl<S, M, const MASK: u32, const PART: u32, const SUB: u32> Pick<S, M, MASK, PART, SUB> {
    /// The selector.
    pub const NEW: Self = Self(PhantomData);
}
/// A block of this pattern covers the state.
pub struct Present<S, M, const MASK: u32, const PART: u32, const SUB: u32>(PhantomData<fn() -> (S, M)>);
/// No block of this pattern covers the state: it adds no verbs.
pub struct Absent<S, M>(PhantomData<fn() -> (S, M)>);
/// A block covers the state.
pub trait ViaBlock<S, M, const MASK: u32, const PART: u32, const SUB: u32> {
    /// Returns the selector of the block that covers the state.
    fn sel(&self) -> Present<S, M, MASK, PART, SUB>;
}
impl<S: VerbBlock<MASK, PART, SUB>, M, const MASK: u32, const PART: u32, const SUB: u32> ViaBlock<S, M, MASK, PART, SUB> for &Pick<S, M, MASK, PART, SUB> {
    fn sel(&self) -> Present<S, M, MASK, PART, SUB> {
        Present(PhantomData)
    }
}
/// No block of this pattern covers the state.
pub trait NoBlock<S, M> {
    /// Returns the selector of no block: the state has none of this pattern.
    fn sel(&self) -> Absent<S, M>;
}
impl<S, M, const MASK: u32, const PART: u32, const SUB: u32> NoBlock<S, M> for Pick<S, M, MASK, PART, SUB> {
    fn sel(&self) -> Absent<S, M> {
        Absent(PhantomData)
    }
}
impl<S, M, const MASK: u32, const PART: u32, const SUB: u32> Present<S, M, MASK, PART, SUB> {
    /// Returns the block's functions.
    ///
    /// The block exists, so a bound it cannot meet for this machine (a verb leaving the value
    /// outside the declared combinations) is a compile error here.
    #[inline]
    pub fn fns(&self) -> Fns<S, M>
    where
        S: StateBlock<M, MASK, PART, SUB>,
    {
        Fns {
            verbs: S::verbs,
            check: S::check,
            perform: S::perform,
            perform_async: S::perform_async,
        }
    }
}
fn not_here<S, M>(s: S, _: &str, _: Arg, _: &mut Emit<'_>) -> Next<M, S> {
    Next::NotHere(s)
}
fn not_here_async<'a, S: 'static, M: 'static>(s: S, _: &'a str, _: Arg, _: &'a mut Emit<'_>) -> NextFuture<'a, M, S> {
    Box::pin(future::ready(Next::NotHere(s)))
}
impl<S: 'static, M: 'static> Absent<S, M> {
    /// Returns functions that find nothing: no verbs, and every step not here.
    #[inline]
    pub fn fns(&self) -> Fns<S, M> {
        Fns {
            verbs: Vec::new,
            check: |_, _| None,
            perform: not_here::<S, M>,
            perform_async: not_here_async::<S, M>,
        }
    }
}
