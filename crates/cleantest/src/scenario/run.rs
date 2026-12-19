//! Mode 1's run: its doors (`run`, `run_into`, `try_run`, `run_in`) and its two modes, blocking
//! and awaited.

use core::{
    any::TypeId,
    fmt,
    future::ready,
    panic::Location,
    pin::Pin,
    task::{Context, Poll, Waker},
};

use cleantest_contract::{Awaited, Blocking, Mode, Scripted};
#[cfg(feature = "generate")]
use serde_yaml_ng::Mapping;

#[cfg(feature = "generate")]
use super::script::deferred;
#[cfg(feature = "generate")]
use crate::generate::{self, Batch};
use crate::{
    Failure, FailureKind, Scenario, Sim,
    against::Model,
    error::Error,
    failure::{fail_test, render},
};

impl<S: Scripted> Scenario<S> {
    /// Runs the same steps against the model `M` too: after every step the SUT and the model
    /// must agree on the refusal, the output (`out:`) and the state, so no expectation is
    /// needed. `M` is built from the same `sut:` (a world model in a world of its own,
    /// from the same `world:`), and its step type is the SUT's, which the compiler checks here.
    /// May be called more than once. With `generate:`, the model is what each drawn case is
    /// checked against.
    ///
    /// ```
    /// # use cleantest::prelude::*;
    /// # use std::collections::VecDeque;
    /// #[derive(serde::Deserialize, Report)]
    /// struct Fifo { cap: usize, items: Vec<u32> }
    /// #[sut]
    /// impl Fifo {
    ///     #[verb]
    ///     fn push(&mut self, v: u32) { if self.items.len() < self.cap { self.items.push(v) } }
    /// }
    /// // The model: a hand `impl Sut` over the real type's step enum.
    /// #[derive(serde::Deserialize, Report)]
    /// struct Model { cap: usize, items: VecDeque<u32> }
    /// impl Sut for Model {
    ///     type Step = <Fifo as Sut>::Step;
    ///     type Refusal = core::convert::Infallible;
    ///     fn from_sut<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> { serde::Deserialize::deserialize(d) }
    ///     fn apply(&mut self, step: &FifoStep) -> Result<(), Self::Refusal> {
    ///         let FifoStep::Push(v) = step;
    ///         if self.items.len() < self.cap { self.items.push_back(*v) }
    ///         Ok(())
    ///     }
    /// }
    /// Fifo::scenario("{ sut: { cap: 1, items: [] }, steps: [ { push: 1 }, { push: 2 } ] }").against::<Model>().run();
    /// ```
    pub fn against<M: Scripted<Step = S::Step>>(mut self) -> Self {
        self.against.push(Model::of::<S, M>());
        self
    }
    /// Hands the blocks of simulated libraries to this scenario's worlds: Miri reads no link
    /// section, so the `use <the crate> as _;` line that links a block elsewhere finds nothing
    /// there. A test that runs in both builds writes the line behind `#[cfg(miri)]`:
    /// `let s = s.with_providers(&[&toy::PROVIDERS]);`. The blocks stay handed over for the
    /// rest of the process, as a linked block is there for all of it.
    #[cfg(miri)]
    #[must_use]
    pub fn with_providers(self, list: &[&'static cleantest_contract::provider::Providers]) -> Self {
        cleantest_contract::__private::hand_over(list);
        self
    }
    /// Starts from a value built in code instead of `sut:` (the crossing from code to data). A
    /// scenario that also has `sut:` fails to load: one start, not two.
    /// A typestate's start is any of its states: `.with_sut(block)` for `AnyBlock::from(block)`.
    pub fn with_sut(mut self, start: impl Into<S>) -> Self {
        self.start = Some(start.into());
        self
    }
    /// Runs inside a `#[cleantest::sim_test]`, awaited whatever the sut's verbs: the scenario's
    /// clock is the `Sim`'s, and a `clock.advance:` step or a polled checkpoint advances
    /// through it, running the `Sim`'s tasks until quiescent. A file's `world: { clock: { at: … } }`
    /// moves the `Sim`'s clock there before the first step (refused when that is earlier than
    /// the `Sim`'s now).
    ///
    /// # Panics
    ///
    /// When the run fails (a load error, a difference, a refusal not expected): the awaited run
    /// fails the test with the report.
    #[track_caller]
    pub fn run_in(mut self, sim: &Sim) -> Run<()> {
        let at = Location::caller();
        self.clock = Some(sim.clock());
        self.sim = Some(sim.clone());
        let fut = self.drive_boxed();
        Run(Box::pin(async move {
            if let Err(f) = fut.await.0 {
                fail_test(at, f.to_string());
            }
        }))
    }
    /// Runs the scenario on `sim` as [`Scenario::run_in`] does, but returns the failure instead of failing the test.
    ///
    /// It is for a test of a sim scenario's report.
    ///
    /// # Errors
    ///
    /// Returns the run's [`Failure`], whose text is the report `run_in` would print.
    pub fn try_run_in(mut self, sim: &Sim) -> Run<Result<(), Failure>> {
        self.clock = Some(sim.clock());
        self.sim = Some(sim.clone());
        let fut = self.drive_boxed();
        Run(Box::pin(async move { fut.await.0 }))
    }
    /// Runs the scenario; every difference fails the test with the report. For a type whose
    /// verbs are all plain `fn`s this returns `()`; when any verb is an `async fn`
    /// (`Mode = Awaited`) it is a future: `.run().await`.
    ///
    /// ```
    /// # use cleantest::prelude::*;
    /// #[derive(Debug, Report)]
    /// enum Refusal { Full }
    /// #[derive(serde::Deserialize, Report)]
    /// struct Fifo { cap: usize, items: Vec<u32> }
    /// #[sut]
    /// impl Fifo {
    ///     #[verb]
    ///     fn push(&mut self, v: u32) -> Result<(), Refusal> {
    ///         if self.items.len() == self.cap { return Err(Refusal::Full) }
    ///         self.items.push(v);
    ///         Ok(())
    ///     }
    /// }
    /// Fifo::scenario(
    ///     r"
    ///     sut: { cap: 1, items: [] }
    ///     steps:
    ///       - push: 1
    ///       - push: 2
    ///         expect_error: Full
    ///     expect: { items: [1], .. }
    ///     ",
    /// )
    /// .run();
    /// ```
    ///
    /// # Panics
    ///
    /// When the run fails (a load error, a difference, a refusal not expected): the test fails
    /// with the report, at this call.
    #[track_caller]
    pub fn run(self) -> <S::Mode as Runs>::Out<()>
    where
        S::Mode: Runs,
    {
        let at = Location::caller();
        let fut = self.drive_boxed();
        <S::Mode as Runs>::finish(Box::pin(async move {
            if let Err(f) = fut.await.0 {
                fail_test(at, f.to_string());
            }
        }))
    }
    /// Runs the scenario and hands back the value its steps left (the crossing from data to
    /// code): the test goes on with it. Every difference fails the test first. Awaited like
    /// `run` when `S` has an `async fn` verb.
    ///
    /// # Panics
    ///
    /// When the run fails: the test fails with the report.
    #[track_caller]
    pub fn run_into(mut self) -> <S::Mode as Runs>::Out<S>
    where
        S::Mode: Runs,
    {
        self.hands_over = true;
        let at = Location::caller();
        let fut = self.drive_boxed();
        <S::Mode as Runs>::finish(Box::pin(async move {
            match fut.await {
                (Ok(()), Some(s)) => s,
                (Ok(()), None) => panic!("run_into: the scenario was skipped, so there is no value to hand back"),
                (Err(f), _) => fail_test(at, f.to_string()),
            }
        }))
    }
    /// Runs the scenario as [`Scenario::run`] does, but returns the failure instead of failing the test.
    ///
    /// It is for a test of the failure report itself.
    ///
    /// ```
    /// # use cleantest::prelude::*;
    /// #[derive(Debug, Report)]
    /// enum Refusal { Full }
    /// #[derive(serde::Deserialize, Report)]
    /// struct Fifo { cap: usize, items: Vec<u32> }
    /// #[sut]
    /// impl Fifo {
    ///     #[verb]
    ///     fn push(&mut self, v: u32) -> Result<(), Refusal> {
    ///         if self.items.len() == self.cap { return Err(Refusal::Full) }
    ///         self.items.push(v);
    ///         Ok(())
    ///     }
    /// }
    /// let f = Fifo::scenario("{ sut: { cap: 1, items: [] }, steps: [ { push: 1 }, { push: 2 } ] }").try_run().unwrap_err();
    /// assert_eq!(f.kind(), cleantest::FailureKind::Refused);
    /// ```
    ///
    /// # Errors
    ///
    /// Returns the run's [`Failure`], whose text is the report `run` would print.
    pub fn try_run(self) -> <S::Mode as Runs>::Out<Result<(), Failure>>
    where
        S::Mode: Runs,
    {
        let fut = self.drive_boxed();
        <S::Mode as Runs>::finish(Box::pin(async move { fut.await.0 }))
    }

    /// The run as one future. The scenario stays armed until the run finishes, so a future
    /// dropped unawaited, or dropped part-way (a `select!` or a `timeout`), fails the test.
    pub(super) fn drive_boxed(mut self) -> Pin<Box<dyn Future<Output = Outcome<S>>>> {
        // A generated scenario runs a batch of drawn cases, each an ordinary run.
        if self.doc.contains_key("generate") && self.load_error.is_none() {
            self.armed = false;
            let at = self.source.clone();
            let out = self.generated();
            return Box::pin(ready((out.map_err(|e| e.into_failure(&at)), None)));
        }
        let awaited = TypeId::of::<S::Mode>() == TypeId::of::<Awaited>();
        self.awaited = awaited;
        Box::pin(self.drive(awaited))
    }
}

/// What `run()` returns for a [`Scripted`] type's mode: the value itself for
/// [`Blocking`], a [`Run`] future for
/// [`Awaited`]. Sealed by the two modes; nothing to implement.
pub trait Runs: Mode {
    /// The result of `run()`, `run_into()` or `try_run()` producing `T`.
    type Out<T: 'static>;
    /// Turns the run's future into this mode's result: polled to its end for [`Blocking`], wrapped as a [`Run`] for [`Awaited`].
    #[doc(hidden)]
    fn finish<T: 'static>(f: Pin<Box<dyn Future<Output = T>>>) -> Self::Out<T>;
}

impl Runs for Blocking {
    type Out<T: 'static> = T;
    fn finish<T: 'static>(mut f: Pin<Box<dyn Future<Output = T>>>) -> T {
        // Every step of a Blocking type is ready at once: one poll ends the run.
        match f.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(v) => v,
            Poll::Pending => panic!(
                "the run of a type whose `Mode` is `Blocking` waited on a future; a `Blocking` type's steps run at once and never pend: a type whose verb awaits is `Mode = Awaited` (its run is `.run().await`)"
            ),
        }
    }
}

impl Runs for Awaited {
    type Out<T: 'static> = Run<T>;
    fn finish<T: 'static>(f: Pin<Box<dyn Future<Output = T>>>) -> Run<T> {
        Run(f)
    }
}

/// The run of a scenario whose type has an `async fn` verb.
///
/// Await it. Runtime-agnostic: it awaits only the verbs' own futures. Not `Send` (the scenario's
/// cells and the verbs' futures stay on the test's task): await it in the test body, which every
/// executor's `#[test]` attribute (`#[tokio::test]`, either flavour) runs with `block_on`; do not
/// `spawn` it. Dropped before it finishes, it fails the test.
#[must_use = "the scenario runs only when awaited: `.run().await`"]
pub struct Run<T>(Pin<Box<dyn Future<Output = T>>>);

impl<T> Future for Run<T> {
    type Output = T;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        self.0.as_mut().poll(cx)
    }
}

impl<T> fmt::Debug for Run<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Run(..)")
    }
}

/// What a run ends with: its failures, and the value its steps left.
pub(super) type Outcome<S> = (Result<(), Failure>, Option<S>);

/// Why a generated scenario failed: a load error of its own, or its batch's failure report.
pub(crate) enum Generated {
    Load(Error),
    #[cfg_attr(not(feature = "generate"), expect(dead_code, reason = "made by the batch, behind `generate`"))]
    Failed(Failure),
    /// A batch whose cases all passed and that failed a `cover:` goal or a health check: what it
    /// never reached, each line with its class.
    #[cfg_attr(not(feature = "generate"), expect(dead_code, reason = "made by the batch, behind `generate`"))]
    Unmet(Vec<(FailureKind, String)>),
}

impl Generated {
    fn into_failure(self, source: &str) -> Failure {
        match self {
            Self::Load(e) => Failure {
                kind: FailureKind::Load,
                report: render(source, &[(FailureKind::Load, e.to_string())]),
                lines: vec![(FailureKind::Load, e.to_string())],
                world: None,
            },
            Self::Failed(f) => f,
            Self::Unmet(lines) => {
                let kind = lines.first().map_or(FailureKind::Unchecked, |l| l.0);
                Failure {
                    kind,
                    report: render(source, &lines),
                    lines,
                    world: None,
                }
            }
        }
    }
}

impl<S: Scripted> Scenario<S> {
    /// The batch of a `generate:` scenario: what it draws, checked against its models.
    #[cfg(feature = "generate")]
    fn generated(self) -> Result<(), Generated> {
        if self.start.is_some() {
            return Err(Generated::Load(Error::Generate(
                "generate: each drawn case starts from `sut:`, built afresh; a start built in code (`.with_sut(..)`) is one value, so it cannot start them all".into(),
            )));
        }
        if self.sim.is_some() {
            return Err(Generated::Load(Error::Generate(
                "generate: a generated batch runs its cases one after another at once; it does not run inside a `#[sim_test]` (`run_in`)".into(),
            )));
        }
        generate::run::<S>(Batch {
            source: self.source.clone(),
            doc: self.doc.clone(),
            models: self.against.clone(),
        })
    }
    /// Without the `generate` feature, a `generate:` file fails its test naming the feature (a
    /// compile error would need the macro to read the YAML).
    #[cfg(not(feature = "generate"))]
    #[expect(clippy::unused_self, reason = "the same signature as with the feature")]
    fn generated(self) -> Result<(), Generated> {
        Err(Generated::Load(Error::Generate(
            "generate: needs cleantest's `generate` feature (add it to the dev-dependency: `cleantest = { …, features = [\"generate\"] }`)".into(),
        )))
    }
}

/// Runs a scenario the runner wrote itself (a generated case, a saved file's replay) at once,
/// with `models` beside it: its failure, or `Ok`. `S` is `Blocking` (a generated batch refuses
/// an async SUT at load).
#[cfg(feature = "generate")]
pub(crate) fn run_doc<S: Scripted>(source: String, doc: &Mapping, models: &[Model]) -> Result<(), Failure> {
    let text = serde_yaml_ng::to_string(doc).unwrap_or_default();
    let mut sc = deferred::<S>(source, &text);
    sc.against = models.to_vec();
    let mut fut = sc.drive_boxed();
    match fut.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready((r, _)) => r,
        Poll::Pending => unreachable!("a generated batch refuses an async SUT at load"),
    }
}
