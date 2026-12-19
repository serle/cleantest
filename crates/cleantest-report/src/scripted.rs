//! `Sut` and `Scripted`: a type a scenario drives, its steps, emissions and capabilities.

#[cfg(feature = "serde")]
use alloc::{boxed::Box, format, string::String, vec::Vec};
#[cfg(feature = "serde")]
use core::{
    any::{Any, type_name},
    future::{self, Future},
    pin::Pin,
};

#[cfg(feature = "serde")]
use serde::{
    Deserializer,
    de::{self, DeserializeOwned},
};

use crate::Report;
#[cfg(feature = "serde")]
use crate::{
    __private::typestate::{WalkCursor, WalkError, WalkStep, short},
    Blocking, Detail, Invariant, Matcher, Mode,
};

/// A capability a scripted type has, or knows of and lacks: decided by the build
/// (`Capability::fixed("dst", cfg!(dst))`) or by the host at run time
/// (`Capability::probed("huge_1g", has_1g_pages)`).
#[derive(Clone, Copy, Debug)]
pub struct Capability {
    pub(super) name: &'static str,
    pub(super) presence: Presence,
}
#[derive(Clone, Copy, Debug)]
pub(super) enum Presence {
    Fixed(bool),
    Probed(fn() -> bool),
}
impl Capability {
    /// Creates a capability the build decides: `Capability::fixed("dst", cfg!(dst))`.
    #[must_use]
    pub const fn fixed(name: &'static str, present: bool) -> Self {
        Self {
            name,
            presence: Presence::Fixed(present),
        }
    }
    /// Creates a capability the host decides, asked when a scenario `requires:` it (a huge-page
    /// pool, a NIC): `Capability::probed("huge_1g", has_1g_pages)`.
    #[must_use]
    pub const fn probed(name: &'static str, probe: fn() -> bool) -> Self {
        Self {
            name,
            presence: Presence::Probed(probe),
        }
    }
    /// The name `requires:` uses.
    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }
    /// Returns whether this build, on this host, has the capability.
    #[must_use]
    pub fn is_present(&self) -> bool {
        match self.presence {
            Presence::Fixed(b) => b,
            Presence::Probed(f) => f(),
        }
    }
}

/// What a step put out, as [`Emit`] hands it to the runner.
#[derive(Clone, Copy)]
#[non_exhaustive]
pub enum Emission<'a> {
    /// The step's own result: a verb's return value, compared with `out:`.
    Output(&'a dyn Report),
    /// One item the step emitted (a protocol's transmit bytes, a lent packet), compared with
    /// `out:` as a list.
    Item(&'a dyn Report),
    /// A coverage label: one of the type's declared `Sut::LABELS`, counted across a generated
    /// batch by `cover:` and refused there by `cover.never`.
    Label(&'static str),
}

/// What a step emitted, written by `Sut::perform` and `Sut::emitted`.
pub struct Emit<'a> {
    pub(super) f: &'a mut dyn FnMut(Emission<'_>),
}
impl<'a> Emit<'a> {
    /// Creates an emitter that hands everything to `f`. The runner builds one per step.
    pub fn new(f: &'a mut dyn FnMut(Emission<'_>)) -> Self {
        Self { f }
    }
    /// Emits the step's result, compared with `out:` while it is still borrowed.
    pub fn output(&mut self, value: &dyn Report) -> &mut Self {
        (self.f)(Emission::Output(value));
        self
    }
    /// Emits an output item, compared with the step's `out:` list while it is still borrowed.
    pub fn item(&mut self, value: &dyn Report) -> &mut Self {
        (self.f)(Emission::Item(value));
        self
    }
    /// Emits a coverage label the step reached (`"ring.wrapped"`), one of the type's `LABELS`.
    ///
    /// A generated batch counts the cases that reach it (`cover:`); a `cover.never` label, or
    /// one the type does not declare, fails the run at the step.
    pub fn label(&mut self, name: &'static str) -> &mut Self {
        (self.f)(Emission::Label(name));
        self
    }
}

/// A type a scenario drives step by step: a system under test (SUT), written by hand.
///
/// It is
/// built from the scenario's `sut:` through its own `Deserialize`, and compared as it reports
/// itself. `#[sut]` on the type's own `impl` block writes this impl for a type whose verbs are
/// plain `fn`s; a hand impl writes `Step`, `Refusal` and `apply`, nothing else. A scenario
/// drives any [`Scripted`] type, and every `Sut` is one.
#[cfg(feature = "serde")]
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be driven by a scenario",
    note = "put `#[sut]` (from `cleantest_contract`) on `{Self}`'s impl block, or implement `Sut`: `type Step`, `type Refusal` and `fn apply`"
)]
pub trait Sut: Report + 'static {
    /// One step, read from an entry of `steps:` (`- push: 3`, `- pop`).
    type Step: DeserializeOwned;
    /// Why a step was refused; `core::convert::Infallible` when steps cannot fail.
    type Refusal: Report;
    /// Builds the start from the scenario's `sut:`. `#[sut]` writes it through the type's own
    /// `Deserialize` when the type has one (or through `in_world` for a world SUT); a hand impl
    /// whose type derives `Deserialize` writes `Self::deserialize(d)`. Default: refused, naming
    /// `.with_sut(start)`, the door for a start built in code.
    ///
    /// # Errors
    ///
    /// Returns `D`'s error when `sut:` does not read as the type; the default always does,
    /// naming `.with_sut(start)`.
    fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error>
    where
        Self: Sized,
    {
        let _ = d;
        let t = short(type_name::<Self>());
        Err(de::Error::custom(format!(
            "`{t}`'s `impl Sut` writes no `from_sut`, so `sut:` cannot build it: if `{t}` derives `Deserialize`, write `fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {{ Self::deserialize(d) }}`; otherwise build the start in code and pass it with `.with_sut(start)`"
        )))
    }

    /// Applies one step. Needs nothing the runner makes.
    ///
    /// # Errors
    ///
    /// Returns the step's refusal when the type refuses the step.
    fn apply(&mut self, step: &Self::Step) -> Result<(), Self::Refusal>;

    /// Performs a step for the runner: `apply`, then `emitted`.
    ///
    /// `#[sut]` overrides it so a verb's return value is the step's output (`out:`); a hand impl
    /// writes `apply` and, when it emits, `emitted`.
    ///
    /// # Errors
    ///
    /// Returns the step's refusal when the type refuses the step.
    fn perform(&mut self, step: &Self::Step, out: &mut Emit<'_>) -> Result<(), Self::Refusal> {
        let r = self.apply(step);
        self.emitted(out);
        r
    }

    /// The table `invariants:` names. `#[sut]` fills it from the type's own [`Invariants`](crate::Invariants)
    /// impl; a hand impl writes `const LIFTED_INVARIANTS: … = <Self as Invariants>::INVARIANTS;`,
    /// or lifts a wrapped type's table. It is never a second table. Default: none.
    const LIFTED_INVARIANTS: &'static [Invariant<Self>] = &[];
    /// Every capability name a scenario may name in `requires:`, present or not. Default: none.
    const CAPABILITIES: &'static [Capability] = &[];
    /// Returns the worlds this value was built in: `#[sut]` writes its world fields (found by
    /// `#[derive(Report)]`); a composite lists every part's. A start built in another world than
    /// the scenario's is refused. Default: none.
    #[doc(hidden)]
    fn __worlds(&self) -> Vec<&dyn Any> {
        Vec::new()
    }
    /// Returns whether the type is built through `in_world` (generic over `W: World`, with
    /// `in_world`): the runner builds the scenario's world first and the type's `Deserialize`
    /// builds in it. Default: no.
    #[doc(hidden)]
    fn __in_world() -> bool {
        false
    }
    /// Returns whether the type is generic over its world (`W: World`): it reads time and files through
    /// it, so the runner gives it the scenario's world, and refuses a start built in another.
    /// Default: no.
    #[doc(hidden)]
    fn __world_sut() -> bool {
        false
    }
    /// Returns why `verb` is not a step at this kind; see [`Scripted::__not_a_verb`].
    #[doc(hidden)]
    fn __not_a_verb(verb: &str) -> Option<String> {
        let _ = verb;
        None
    }
    /// The key of `sut:` that `seed:` sets. Default: none (a `seed:` is a load error).
    const SEED: Option<&'static str> = None;
    /// The custom matchers this type's scenarios may name in `$satisfies:`: the one
    /// home, beside `CAPABILITIES`. `#[sut(matchers = [..])]` writes it. Default: none.
    const MATCHERS: &'static [&'static dyn Matcher] = &[];
    /// Lists every coverage label the type emits through `Emit::label`.
    ///
    /// `cover:` and `cover.never` name only these: a name outside it fails the load, and an
    /// emitted label outside it fails the run. `#[sut(labels = ["ring.wrapped", ..])]` writes
    /// it. Default: none.
    const LABELS: &'static [&'static str] = &[];

    /// Writes the last step's emissions to `out`: items (`out:`), labels (`cover:`), drawn steps.
    /// Default: nothing.
    fn emitted(&mut self, out: &mut Emit<'_>) {
        let _ = out;
    }
    /// Returns whether this host cannot run the scenario, decided after `sut:` is built; the
    /// reason goes to `why` ("no ConnectX-6; found `mlx5_0` at 25G"). Default: never.
    fn skip(&self, why: Detail<'_>) -> bool {
        let _ = why;
        false
    }
    /// Writes the context printed at the top of a failure: a board directory, a peer's pid.
    fn describe(&self, out: Detail<'_>) {
        let _ = out;
    }
    /// Returns the parameter names of `verb` (`["price", "qty"]`), so a step may give several
    /// arguments as a list in that order (`- quote: [4.1, 4.3]`). `#[sut]` writes it; a hand
    /// impl that forwards to a scripted type forwards it (`<Inner as Sut>::verb_params(verb)`).
    /// Default `None`: a step of several arguments is a map of their names only.
    fn verb_params(verb: &str) -> Option<&'static [&'static str]> {
        let _ = verb;
        None
    }
    /// Returns every verb, so an unknown step is reported with the verbs there are ("unknown step
    /// `ad`; Watchlist's steps: add, remove, …"). `#[sut]` writes it; a forwarding impl
    /// forwards it. Default: empty, and an unknown step is reported in serde's words.
    fn verb_names() -> Vec<String> {
        Vec::new()
    }
}

/// The future of one step: its refusal, or `()`.
#[cfg(feature = "serde")]
pub type StepFuture<'a, E> = Pin<Box<dyn Future<Output = Result<(), E>> + 'a>>;

/// What a scenario drives.
///
/// Every [`Sut`] (a type whose verbs are plain `fn`s, `Mode = Blocking`), and every type
/// `#[sut]` writes with an `async fn` verb (`Mode = Awaited`, whose `run()` is awaited) or as a
/// composite of parts. Nothing to implement by hand for a sync type: implement [`Sut`]. An async type by hand implements this trait and names `Mode`.
#[cfg(feature = "serde")]
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be driven by a scenario",
    note = "put `#[sut]` (from `cleantest_contract`) on `{Self}`'s impl block, or implement `Sut`: `type Step`, `type Refusal` and `fn apply`",
    note = "a type generic over its world (`W: World`) is scripted in a test's world only: where the type is written in full, name `T<SimWorld>` (`Scenario<Desk<SimWorld>>`, a composite's field `Desk<SimWorld>`); `Desk::scenario(..)` infers it"
)]
pub trait Scripted: Report + 'static {
    /// One step.
    type Step: DeserializeOwned;
    /// Why a step was refused.
    type Refusal: Report;
    /// Whether `run()` returns at once ([`Blocking`]) or is a future to await ([`Awaited`](crate::Awaited)).
    type Mode: Mode;
    /// Builds the start from the scenario's `sut:` value; see [`Sut::from_sut`].
    ///
    /// # Errors
    ///
    /// Returns `D`'s error when `sut:` does not read as the type; the default always does,
    /// saying the type is not built from `sut:`.
    fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error>
    where
        Self: Sized,
    {
        let _ = d;
        Err(de::Error::custom(format!(
            "`{}` is not built from `sut:` (it has no `Deserialize`): build the start in code and pass it with `.with_sut(start)`",
            type_name::<Self>()
        )))
    }
    /// Returns why `verb`, a marked verb of a typestate, is not a step at this kind (its `where`
    /// clause, or a refusal that neither hands the value back nor reports here); `None`
    /// otherwise.
    /// `#[sut]` writes it.
    #[doc(hidden)]
    fn __not_a_verb(verb: &str) -> Option<String> {
        let _ = verb;
        None
    }
    /// Performs a step at once (a `Blocking` type's every step).
    ///
    /// # Errors
    ///
    /// Returns the step's refusal when the type refuses the step.
    fn perform(&mut self, step: &Self::Step, out: &mut Emit<'_>) -> Result<(), Self::Refusal>;
    /// Performs a step as a future that holds the SUT alone (`&mut self`) until it ends.
    fn perform_async<'a, 'b: 'a>(&'a mut self, step: &'a Self::Step, out: &'a mut Emit<'b>) -> StepFuture<'a, Self::Refusal>;
    /// Performs a step whose verb takes `&self` (an `async fn(&self, …)`): a future that shares
    /// the SUT, so later steps can run while it is in flight. `None` for any other verb.
    fn perform_shared<'a, 'b: 'a>(&'a self, step: &'a Self::Step, out: &'a mut Emit<'b>) -> Option<StepFuture<'a, Self::Refusal>> {
        let _ = (step, out);
        None
    }
    /// Returns whether `step`'s verb takes `&self` ([`Scripted::perform_shared`]). Default: none does.
    fn shares_sut(step: &Self::Step) -> bool {
        let _ = step;
        false
    }
    /// Returns the worlds the value holds; see [`Sut::__worlds`].
    #[doc(hidden)]
    fn __worlds(&self) -> Vec<&dyn Any> {
        Vec::new()
    }
    /// Returns whether the type is built through `in_world`; see [`Sut::__in_world`].
    #[doc(hidden)]
    fn __in_world() -> bool {
        false
    }
    /// Returns whether the type is a world SUT; see [`Sut::__world_sut`].
    #[doc(hidden)]
    fn __world_sut() -> bool {
        false
    }
    /// The invariants checked after every step; see [`Sut::LIFTED_INVARIANTS`].
    const LIFTED_INVARIANTS: &'static [Invariant<Self>] = &[];
    /// The capabilities a scenario of the type needs; see [`Sut::CAPABILITIES`].
    const CAPABILITIES: &'static [Capability] = &[];
    /// The key of `sut:` that `seed:` sets; see [`Sut::SEED`].
    const SEED: Option<&'static str> = None;
    /// The type's custom matchers; see [`Sut::MATCHERS`].
    const MATCHERS: &'static [&'static dyn Matcher] = &[];
    /// The labels `cover:` may name; see [`Sut::LABELS`].
    const LABELS: &'static [&'static str] = &[];
    /// Returns whether this host cannot run the scenario, writing why; see [`Sut::skip`].
    fn skip(&self, why: Detail<'_>) -> bool {
        let _ = why;
        false
    }
    /// Writes what the failure report shows of the value; see [`Sut::describe`].
    fn describe(&self, out: Detail<'_>) {
        let _ = out;
    }
    /// Returns a verb's parameter names; see [`Sut::verb_params`].
    fn verb_params(verb: &str) -> Option<&'static [&'static str]> {
        let _ = verb;
        None
    }
    /// Returns the verbs' names; see [`Sut::verb_names`].
    fn verb_names() -> Vec<String> {
        Vec::new()
    }
    /// A typestate machine (`#[sut(states = ..)]`): the runner walks the script through its
    /// states before the first step. Default: no.
    #[doc(hidden)]
    const __TYPESTATE: bool = false;
    /// Walks the script from this value's state (a typestate machine). Default: nothing to walk.
    ///
    /// # Errors
    ///
    /// Returns a [`WalkError`] for the first step that the state it is performed in cannot take.
    #[doc(hidden)]
    fn __walk(&self, steps: &[WalkStep<'_, Self::Step>]) -> Result<(), WalkError> {
        let _ = steps;
        Ok(())
    }
    /// Returns the verbs a generated step may be drawn from after the cursor's prefix. Default:
    /// `None`, no restriction; a typestate machine answers the verbs its walk accepts.
    #[doc(hidden)]
    fn __drawable(&self, cursor: &mut WalkCursor<'_, Self::Step>) -> Option<Vec<String>> {
        let _ = cursor;
        None
    }
    /// Checks that `step` can run in the state this value is in now. Default: it can.
    ///
    /// # Errors
    ///
    /// Returns a [`WalkError`] saying why the state the value is in cannot take `step`.
    #[doc(hidden)]
    fn __here(&self, step: &Self::Step) -> Result<(), WalkError> {
        let _ = step;
        Ok(())
    }
    /// Returns a composite's parts, by name: a part `sut:` leaves out reads as an empty map.
    /// `#[sut]` on a composite struct writes it. Default: none (not a composite).
    fn parts() -> &'static [&'static str] {
        &[]
    }
    /// Returns a composite's parts' invariants, each named by its part's path (`cap.within_two`, and
    /// `a.b.name` through a nested composite): checked by default like the composite's own.
    /// `#[sut]` on a composite struct writes it. Default: none (not a composite).
    #[doc(hidden)]
    fn part_invariants() -> Vec<String> {
        Vec::new()
    }
    /// Checks the part invariant `path` (one of [`Scripted::part_invariants`]); `None` when no
    /// part has it. `#[sut]` on a composite struct writes it.
    #[doc(hidden)]
    fn check_part_invariant(&self, path: &str, why: Detail<'_>) -> Option<bool> {
        let _ = (path, why);
        None
    }
}

#[cfg(feature = "serde")]
impl<S: Sut> Scripted for S {
    type Step = S::Step;
    type Refusal = S::Refusal;
    type Mode = Blocking;
    fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        <S as Sut>::from_sut(d)
    }
    fn __not_a_verb(verb: &str) -> Option<String> {
        <S as Sut>::__not_a_verb(verb)
    }
    fn perform(&mut self, step: &Self::Step, out: &mut Emit<'_>) -> Result<(), Self::Refusal> {
        Sut::perform(self, step, out)
    }
    fn perform_async<'a, 'b: 'a>(&'a mut self, step: &'a Self::Step, out: &'a mut Emit<'b>) -> StepFuture<'a, Self::Refusal> {
        Box::pin(future::ready(Sut::perform(self, step, out)))
    }
    fn __worlds(&self) -> Vec<&dyn Any> {
        Sut::__worlds(self)
    }
    fn __in_world() -> bool {
        <S as Sut>::__in_world()
    }
    fn __world_sut() -> bool {
        <S as Sut>::__world_sut()
    }
    const LIFTED_INVARIANTS: &'static [Invariant<Self>] = <S as Sut>::LIFTED_INVARIANTS;
    const CAPABILITIES: &'static [Capability] = <S as Sut>::CAPABILITIES;
    const SEED: Option<&'static str> = <S as Sut>::SEED;
    const MATCHERS: &'static [&'static dyn Matcher] = <S as Sut>::MATCHERS;
    const LABELS: &'static [&'static str] = <S as Sut>::LABELS;
    fn skip(&self, why: Detail<'_>) -> bool {
        Sut::skip(self, why)
    }
    fn describe(&self, out: Detail<'_>) {
        Sut::describe(self, out)
    }
    fn verb_params(verb: &str) -> Option<&'static [&'static str]> {
        <S as Sut>::verb_params(verb)
    }
    fn verb_names() -> Vec<String> {
        <S as Sut>::verb_names()
    }
}
