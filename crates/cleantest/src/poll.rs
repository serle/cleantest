//! Checks over time: `expect_eventually(probe)` passes as soon as one sample
//! satisfies the whole chain and fails at the deadline; `expect_consistently(probe)` holds for
//! every sample over a window and fails on the first sample that breaks it.
//!
//! Time is simulated: the check takes a [`Drive`] (a `SimClock`, a `Sim`, or a
//! `TokioClock`) and, between samples, advances it by `.every(d)`; it never waits on the wall.
//! The probe is a closure called once per sample: `|| book.best_bid()` (the check runs when
//! its statement ends), or `async || gw.best_bid().await` (the check is a future, `.await`).

use core::{future::IntoFuture, marker::PhantomData, panic::Location, pin::Pin, time::Duration};
use std::thread;

use cleantest_contract::{Awaited, Blocking, Report};

use crate::{
    FailureKind,
    clock::{Drive, SyncDrive},
    failure::{fail_test, render},
    fluent::{Expectation, Operand, Shared, chain_methods, m, source_label_of},
    kernel::require_kernel,
    ledger::note_check,
    value::{Canon, of, show_duration},
};

/// The interval between samples when the chain names none: 10ms (Gomega's default too).
pub const DEFAULT_EVERY: Duration = Duration::from_millis(10);

/// The most samples one polled check takes: a window over `every` beyond it is refused (raise
/// `every`).
pub const MAX_SAMPLES: u128 = 1_000_000;

/// A closure a polled check samples on the clock `D`.
///
/// `|| value` (mode [`Blocking`]: the check runs when its statement ends; `D` a `SimClock`) or
/// `async || value` (mode [`Awaited`]: the check is a future to `.await`; any [`Drive`]); its value
/// is any [`Report`] type. Sealed; nothing to implement.
#[diagnostic::on_unimplemented(
    message = "`{Self}` cannot be polled on `{D}`",
    label = "a probe: `|| value` on a `SimClock`, `async || value` on a `Sim` or a `TokioClock`",
    note = "a blocking probe `|| …` moves a `SimClock` at once; a `Sim` runs its tasks and tokio's time is a runtime's, so on those write `async || …` and `.await` the check",
    note = "the probe's value must be `Report`"
)]
pub trait Probe<M, D>: sealed::Sealed<M> {}
impl<F: FnMut() -> R, R: Report, D: SyncDrive> Probe<Blocking, D> for F {}
impl<F: AsyncFnMut() -> R, R: Report, D: Drive> Probe<Awaited, D> for F {}

mod sealed {
    use super::{Awaited as Awaits, Blocking as Blocks, Canon, Report, of};
    pub trait Sealed<K> {
        /// Whether the probe is an async closure, awaited at each sample.
        const AWAITS: bool;
        /// Samples a blocking probe once, without awaiting (a blocking check's loop).
        fn now(&mut self) -> Canon;
        /// Samples the probe once, awaiting it when it is async (an awaited check's loop).
        #[expect(async_fn_in_trait, reason = "sealed: no impl outside this module")]
        async fn next(&mut self) -> Canon;
    }
    impl<F: FnMut() -> R, R: Report> Sealed<Blocks> for F {
        const AWAITS: bool = false;
        fn now(&mut self) -> Canon {
            of(&self())
        }
        async fn next(&mut self) -> Canon {
            of(&self())
        }
    }
    impl<F: AsyncFnMut() -> R, R: Report> Sealed<Awaits> for F {
        const AWAITS: bool = true;
        fn now(&mut self) -> Canon {
            unreachable!("an async probe is awaited")
        }
        async fn next(&mut self) -> Canon {
            of(&self().await)
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Eventually,
    Consistently,
}

/// A polled check.
///
/// The fluent chain (every core matcher), sampled until it holds (`expect_eventually`, deadline
/// `.within(d)`) or while it must hold (`expect_consistently`, window `.during(d)`), every
/// `.every(d)` (default [`DEFAULT_EVERY`]). Between samples it advances the clock by `every`; the
/// deadline and every reported time are the clock's. A blocking one runs when its statement ends;
/// an awaited one runs at `.await`, and fails the test if dropped unawaited.
pub struct PolledCheck<'a, F: Probe<K, D>, K, D: Drive> {
    probe: F,
    kind: Kind,
    ops: Vec<Expectation>,
    matchers: usize,
    window: Option<Duration>,
    /// Which method set the window (`.within`: `Eventually`; `.during`: `Consistently`).
    window_by: Option<Kind>,
    every: Duration,
    at: &'static Location<'static>,
    into: Option<&'a Shared>,
    context: Option<String>,
    clock: &'a D,
    done: bool,
    _k: PhantomData<K>,
}

/// Checks that a check eventually holds, sampling until it does or its window ends.
///
/// `expect_eventually(&clock, || book.best_bid()).some(12.0).within(2s)`. Passes at the first
/// sample that satisfies the whole chain; fails at the deadline with the last value seen, the
/// number of samples and the time taken.
///
/// ```
/// use core::time::Duration;
///
/// use cleantest::prelude::*;
///
/// let clock = SimClock::at_zero();
/// let start = clock.now();
/// expect_eventually(&clock, || clock.now() > start).eq(true).within(Duration::from_millis(50));
/// ```
///
/// # Panics
///
/// When the chain has not held by the deadline, or `.within` is missing: the test fails with the
/// last value seen.
#[track_caller]
#[must_use = "a polled check runs when its statement ends (or, for an async probe, when awaited): give it a matcher and `.within(..)` / `.during(..)`"]
pub fn expect_eventually<'a, K, D: Drive, F: Probe<K, D>>(clock: &'a D, probe: F) -> PolledCheck<'a, F, K, D> {
    PolledCheck::new(clock, probe, Kind::Eventually, Location::caller(), None, None)
}

/// Checks that a check keeps holding.
///
/// `expect_consistently(&clock, || book.crossed()).eq(false).during(500ms)`. Samples over the whole
/// window; fails at the first sample that breaks it, with that sample and when it was taken.
///
/// # Panics
///
/// When a sample breaks the chain, or `.during` is missing: the test fails with that sample.
#[track_caller]
#[must_use = "a polled check runs when its statement ends (or, for an async probe, when awaited): give it a matcher and `.within(..)` / `.during(..)`"]
pub fn expect_consistently<'a, K, D: Drive, F: Probe<K, D>>(clock: &'a D, probe: F) -> PolledCheck<'a, F, K, D> {
    PolledCheck::new(clock, probe, Kind::Consistently, Location::caller(), None, None)
}

impl<'a, F: Probe<K, D>, K, D: Drive> PolledCheck<'a, F, K, D> {
    pub(crate) fn new(clock: &'a D, probe: F, kind: Kind, at: &'static Location<'static>, into: Option<&'a Shared>, context: Option<String>) -> Self {
        require_kernel();
        PolledCheck {
            probe,
            kind,
            ops: vec![],
            matchers: 0,
            window: None,
            window_by: None,
            every: DEFAULT_EVERY,
            at,
            into,
            context,
            clock,
            done: false,
            _k: PhantomData,
        }
    }
    pub(crate) fn eventually_in(clock: &'a D, probe: F, at: &'static Location<'static>, into: &'a Shared, context: Option<String>) -> Self {
        Self::new(clock, probe, Kind::Eventually, at, Some(into), context)
    }
    pub(crate) fn consistently_in(clock: &'a D, probe: F, at: &'static Location<'static>, into: &'a Shared, context: Option<String>) -> Self {
        Self::new(clock, probe, Kind::Consistently, at, Some(into), context)
    }
    fn check(mut self, op: &Expectation) -> Self {
        note_check();
        self.matchers += 1;
        self.ops.push(op.clone());
        self
    }
    /// `$eq` … `$ge` with a Rust operand: the one engine (a polled sample is a canonical
    /// value; a type that reports as text is refused for ordering, as in YAML).
    fn check_typed(self, op: &str, v: &(impl Operand + ?Sized)) -> Self {
        self.check(&Expectation::with(op, v))
    }

    chain_methods!();

    /// Sets the deadline of `expect_eventually`, which it requires (checked when the check runs).
    ///
    /// `Duration::ZERO` is a single sample. On `expect_consistently` it is refused: its window
    /// is `.during`.
    pub fn within(mut self, d: Duration) -> Self {
        self.window = Some(d);
        self.window_by = Some(Kind::Eventually);
        self
    }
    /// Sets the window of `expect_consistently`, which it requires (checked when the check runs).
    ///
    /// On `expect_eventually` it is refused: its deadline is `.within`.
    pub fn during(mut self, d: Duration) -> Self {
        self.window = Some(d);
        self.window_by = Some(Kind::Consistently);
        self
    }
    /// Sets the simulated time between samples: more than zero, and at most [`MAX_SAMPLES`] in
    /// the window.
    ///
    /// The default is [`DEFAULT_EVERY`] (10ms).
    pub fn every(mut self, d: Duration) -> Self {
        self.every = d;
        self
    }
    fn label(&self) -> String {
        let l = source_label_of(self.at, usize::from(self.into.is_none()));
        let l = l.trim().trim_start_matches("async ").trim_start_matches("move ");
        let l = l.strip_prefix("||").unwrap_or(l).trim();
        let l = l.strip_suffix(".await").unwrap_or(l);
        match &self.context {
            Some(c) => format!("{c}: {l}"),
            None => l.to_owned(),
        }
    }

    /// The chain's lines for one sample (empty: it holds), paths relative to the probe.
    fn verdict(&self, v: &Canon) -> Vec<String> {
        let names = self.into.map(|s| s.names.borrow().clone()).unwrap_or_default();
        let ms = self.into.map(|s| s.matchers.borrow().clone()).unwrap_or_default();
        let mut d = vec![];
        for op in &self.ops {
            op.diff(v, "", &names, &ms, &mut d);
        }
        d
    }

    /// Lines for a failure: `label…: expected X <tail_want>, <got_word> Y <tail_got>`.
    fn shape(&self, lines: Vec<String>, want: &str, got: &str, tail: &str) -> Vec<String> {
        let p = self.label();
        lines
            .into_iter()
            .map(|l| {
                let l = match l.strip_prefix("<root>") {
                    Some(rest) => format!("{p}{rest}"),
                    None if l.starts_with('[') => format!("{p}{l}"),
                    None => format!("{p}.{l}"),
                };
                match l.rfind(", got ") {
                    Some(i) => format!("{}{want}, {got} {}{tail}", &l[..i], &l[i + ", got ".len()..]),
                    None => format!("{l}{tail}"),
                }
            })
            .collect()
    }

    fn preflight(&self) -> Option<Vec<String>> {
        let p = self.label();
        if self.matchers == 0 {
            return Some(vec![format!("{p}: the polled check has no matcher, so it checks nothing: add one (`.eq(..)`, `.some(..)`, …)")]);
        }
        match (self.kind, self.window_by) {
            (Kind::Eventually, Some(Kind::Consistently)) => {
                return Some(vec![format!(
                    "{p}: `.during(..)` is `expect_consistently`'s window; `expect_eventually` takes a deadline, `.within(Duration)`"
                )]);
            }
            (Kind::Consistently, Some(Kind::Eventually)) => {
                return Some(vec![format!(
                    "{p}: `.within(..)` is `expect_eventually`'s deadline; `expect_consistently` takes a window, `.during(Duration)`"
                )]);
            }
            _ => {}
        }
        if self.window.is_none() {
            let m = match self.kind {
                Kind::Eventually => "`expect_eventually` needs a deadline: `.within(Duration)`",
                Kind::Consistently => "`expect_consistently` needs a window: `.during(Duration)`",
            };
            return Some(vec![format!("{p}: {m}")]);
        }
        if self.every.is_zero() {
            return Some(vec![format!("{p}: `.every(..)` must be more than 0: it is the simulated time between samples")]);
        }
        let w = self.window.unwrap_or_default();
        if w.as_nanos() / self.every.as_nanos() > MAX_SAMPLES {
            return Some(vec![format!(
                "{p}: {} every {} is more than {MAX_SAMPLES} samples: raise `.every(..)`",
                show_duration(w),
                show_duration(self.every)
            )]);
        }
        None
    }

    /// One step of the loop, after a sample taken at `t` (since start) that took `took`.
    /// `Some(lines)`: the check is over (empty lines: it passed).
    fn after_sample(&self, v: &Canon, n: u32, t: Duration, took: Duration) -> Option<Vec<String>> {
        let w = self.window.unwrap_or_default();
        let lines = self.verdict(v);
        let p = self.label();
        match self.kind {
            Kind::Eventually => {
                if lines.is_empty() {
                    return Some(vec![]);
                }
                if took > w && !w.is_zero() {
                    return Some(vec![format!(
                        "{p}: one sample took {}, longer than the deadline {}: the probe itself is too slow",
                        show_duration(took),
                        show_duration(w)
                    )]);
                }
                if t >= w {
                    let s = if n == 1 { "sample" } else { "samples" };
                    return Some(self.shape(lines, &format!(" within {}", show_duration(w)), "last got", &format!(" after {n} {s} ({})", show_duration(t))));
                }
                None
            }
            Kind::Consistently => {
                if !lines.is_empty() {
                    return Some(self.shape(lines, &format!(" during {}", show_duration(w)), "got", &format!(" at sample {n} ({} in)", show_duration(t))));
                }
                if took > w && !w.is_zero() {
                    return Some(vec![format!(
                        "{p}: one sample took {}, longer than the window {}: the probe itself is too slow",
                        show_duration(took),
                        show_duration(w)
                    )]);
                }
                if t >= w { Some(vec![]) } else { None }
            }
        }
    }

    fn report(&mut self, lines: Vec<String>) {
        self.done = true;
        if lines.is_empty() {
            return;
        }
        match self.into {
            Some(s) => s.failures.borrow_mut().extend(lines.into_iter().map(|l| (FailureKind::Mismatch, l))),
            None => {
                let f: Vec<_> = lines.into_iter().map(|l| (FailureKind::Mismatch, l)).collect();
                let src = format!("{}:{} (inline)", self.at.file(), self.at.line());
                fail_test(self.at, render(&src, &f));
            }
        }
    }

    fn run_blocking(&mut self) -> Vec<String> {
        if let Some(l) = self.preflight() {
            return l;
        }
        let w = self.window.unwrap_or_default();
        let start = Drive::now(self.clock);
        let mut n = 0;
        loop {
            let t0 = Drive::now(self.clock);
            let v = sealed::Sealed::now(&mut self.probe);
            n += 1;
            let t1 = Drive::now(self.clock);
            if let Some(l) = self.after_sample(&v, n, t1 - start, t1 - t0) {
                return l;
            }
            let left = w.saturating_sub(t1 - start);
            self.clock.advance_now(self.every.min(left));
        }
    }
}

impl<'a, F: Probe<K, D> + 'a, K: 'a, D: Drive> IntoFuture for PolledCheck<'a, F, K, D> {
    type Output = ();
    type IntoFuture = Pin<Box<dyn Future<Output = ()> + 'a>>;
    fn into_future(mut self) -> Self::IntoFuture {
        Box::pin(async move {
            let lines = match self.preflight() {
                Some(l) => l,
                None => {
                    let w = self.window.unwrap_or_default();
                    let start = Drive::now(self.clock);
                    let mut n = 0;
                    loop {
                        let t0 = Drive::now(self.clock);
                        let v = sealed::Sealed::next(&mut self.probe).await;
                        n += 1;
                        let t1 = Drive::now(self.clock);
                        if let Some(l) = self.after_sample(&v, n, t1 - start, t1 - t0) {
                            break l;
                        }
                        let left = w.saturating_sub(t1 - start);
                        self.clock.advance_async(self.every.min(left)).await;
                    }
                }
            };
            self.report(lines);
        })
    }
}

impl<F: Probe<K, D>, K, D: Drive> Drop for PolledCheck<'_, F, K, D> {
    fn drop(&mut self) {
        if self.done || thread::panicking() {
            return;
        }
        let lines = if <F as sealed::Sealed<K>>::AWAITS {
            let p = self.label();
            vec![format!("{p}: the polled check was never awaited: an async probe's check runs at `.await`")]
        } else {
            self.run_blocking()
        };
        self.report(lines);
    }
}
