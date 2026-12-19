//! Mode 1's steps: starting one, running one in sync, what a run shares between its steps,
//! and the guard that fails a run dropped part-way.

use core::{
    cell::{Cell, RefCell},
    future::poll_fn,
    panic::AssertUnwindSafe,
    pin::Pin,
    task::{Context, Poll},
};
use std::{
    panic,
    rc::Rc,
    sync::{PoisonError, atomic::Ordering},
    thread,
};

use cleantest_contract::{__private::RunnerWorld, Emission, Emit, Scripted, SimClock, SimWorld};
use serde_yaml_ng::{Mapping, Value as Y};

use crate::{
    FailureKind, Scenario,
    against::Sides,
    failure::render,
    scenario::script::{Flight, InFlightAtEnd, Script, StepEnd, sync_hook},
    value::{Canon, of},
};

impl<S: Scripted> Scenario<S> {
    /// Drop the SUT at the scenario's end. A declined call its `Drop` makes is recorded in the
    /// world, and its panic is caught here: `expect_declined:` takes it, or the world's end
    /// reports it. Any other panic goes on.
    pub(super) fn drop_sut(&self, sys: S) -> Option<S> {
        let before = self.world.get().map_or(0, SimWorld::declined_count);
        if let Err(p) = panic::catch_unwind(AssertUnwindSafe(move || drop(sys))) {
            let after = self.world.get().map_or(0, SimWorld::declined_count);
            if after <= before {
                panic::resume_unwind(p);
            }
        }
        None
    }

    /// Starts an async step: poll it until it completes (`Some`), or until it goes in flight
    /// (`None`). It goes in flight when it pends with a wait on the scenario's clock; any other
    /// wait is awaited as usual (its executor, or the thread that answers, wakes it).
    ///
    /// "A wait on the clock": on the scenario's own clock, a sleep registered inside the step's
    /// poll (through any combinator: the poll is tagged, `SimClock::in_step`) is pending once
    /// counted threads are parked. Under a `Sim`, the sim reached quiescence since the step's
    /// last poll (no task ready, no counted thread running) and a deadline is pending: the
    /// step may wait on a task that waits on the clock. Going in flight never fails a step: a
    /// step in flight is waited for at its `await:` and at the end of the script.
    pub(super) async fn start_step(&self, fl: &mut Flight<'_>) -> Option<StepEnd> {
        let clock = self.clock.clone();
        let mut idle: Option<Pin<Box<dyn Future<Output = ()>>>> = None;
        let token = fl.token;
        poll_fn(|cx| {
            *fl.wake.outer.lock().unwrap_or_else(PoisonError::into_inner) = Some(cx.waker().clone());
            let mut polled = false;
            while fl.wake.woken.swap(false, Ordering::AcqRel) {
                polled = true;
                let waker = fl.waker.clone();
                if let Poll::Ready(end) = tagged(clock.as_ref(), token, || fl.fut.as_mut().poll(&mut Context::from_waker(&waker))) {
                    return Poll::Ready(Some(end));
                }
            }
            match (&self.sim, &clock) {
                (Some(sim), Some(c)) => {
                    // Quiescence is measured from the step's latest poll.
                    if polled || idle.is_none() {
                        idle = Some(Box::pin(sim.idle()));
                    }
                    match idle.as_mut().map(|i| i.as_mut().poll(cx)) {
                        Some(Poll::Ready(())) if fl.wake.woken.load(Ordering::Acquire) => {
                            cx.waker().wake_by_ref();
                            Poll::Pending
                        }
                        // Quiescent with a deadline pending: an advance may move the step.
                        Some(Poll::Ready(())) if !c.pending().is_empty() => Poll::Ready(None),
                        // Otherwise only a wake from off the clock moves it: awaited.
                        _ => Poll::Pending,
                    }
                }
                (None, Some(c)) if c.waits_on(token) => {
                    // A counted thread still running may wake the step: let it park first.
                    c.quiesce();
                    if fl.wake.woken.load(Ordering::Acquire) {
                        cx.waker().wake_by_ref();
                        Poll::Pending
                    } else {
                        Poll::Ready(None)
                    }
                }
                _ => Poll::Pending,
            }
        })
        .await
    }

    /// Performs a sync step. When it waits on the scenario's clock, the hook drives the script
    /// from inside the wait (see [`sync_hook`]); `None` when the script ended with it in flight.
    #[expect(clippy::too_many_arguments, reason = "one internal call site")]
    pub(super) fn sync_step(&self, script: &Rc<Script>, cell: &RefCell<S>, i: usize, verb: &str, map: &Mapping, step: &S::Step, token: u64) -> Option<StepEnd> {
        let Ok(mut g) = cell.try_borrow_mut() else { return Some(StepEnd::Held) };
        *script.held.borrow_mut() = Some((i, verb.to_owned(), map.get("as").and_then(Y::as_str).map(str::to_owned)));
        if let Some(c) = &script.clock {
            let sc = script.clone();
            if self.sim.is_some() {
                c.set_hook(Some(Box::new(move |what, _| {
                    let (i, verb, _) = sc.held.borrow().clone().expect("invariant: the hook fires only while a sync step holds the SUT");
                    sc.fail(
                        FailureKind::Mismatch,
                        format!(
                            "at steps[{i}] `{verb}`: the step blocks its thread (it {what}) under `run_in(&sim)`, where the sim's tasks run only when the test awaits: make the verb an `async fn`"
                        ),
                    );
                    panic::resume_unwind(Box::new(InFlightAtEnd));
                })));
            } else {
                c.set_hook(Some(Box::new(move |what, fired| sync_hook(&sc, what, fired))));
            }
        }
        let mut output: Option<Canon> = None;
        let mut items: Vec<Canon> = Vec::new();
        let mut labels: Vec<&'static str> = Vec::new();
        let r = {
            let mut sink = |em: Emission<'_>| match em {
                Emission::Output(v) => output = Some(of(v)),
                Emission::Item(v) => items.push(of(v)),
                Emission::Label(l) => labels.push(l),
                _ => {}
            };
            let mut emit = Emit::new(&mut sink);
            // Tagged with the step's token, so its wait orders by send order at a tie.
            panic::catch_unwind(AssertUnwindSafe(|| tagged(script.clock.as_ref(), token, || g.perform(step, &mut emit).map_err(|e| of(&e)))))
        };
        if let Some(c) = &script.clock {
            c.set_hook(None);
        }
        match r {
            Ok(r) => Some(StepEnd::Done(r, output, items, labels)),
            Err(p) if p.is::<InFlightAtEnd>() => None,
            Err(p) => panic::resume_unwind(p),
        }
    }
}

/// Runs `f` as the poll of step `token` of a scenario whose clock is `clock` (see
/// `SimClock::in_step`); with no clock, just `f`.
pub(super) fn tagged<R>(clock: Option<&SimClock>, token: u64, f: impl FnOnce() -> R) -> R {
    match clock {
        Some(c) => c.in_step(token, f),
        None => f(),
    }
}

/// A relation's label at a point: `steps[1] `quote` (relation)`, `steps[3] (checkpoint, relation)`.
pub(super) fn relation_at(at: &str) -> String {
    match at.strip_suffix(')') {
        Some(head) if at.ends_with("(checkpoint)") => format!("{head}, relation)"),
        _ => format!("{at} (relation)"),
    }
}

/// What a mode-1 run shares between its steps.
pub(super) struct Run1<'c, S> {
    pub(super) cell: &'c RefCell<S>,
    pub(super) script: Rc<Script>,
    /// The `invariants:` named.
    pub(super) invariants: Vec<String>,
    pub(super) relations: Vec<(String, Y)>,
    /// The relations and invariants (`invariant <name>`) already reported broken: each is
    /// reported once, where it first broke.
    pub(super) broken: RefCell<Vec<String>>,
    /// Points whose checks waited because a step in flight held the sut alone.
    pub(super) deferred: RefCell<Vec<String>>,
    pub(super) refused_names: RefCell<Vec<(String, usize)>>,
    /// How many checks the scenario makes: none is a failure.
    pub(super) checks: Cell<usize>,
    /// `.against`'s models, run beside the SUT.
    pub(super) against: Sides,
    /// `cover.never`'s labels: one emitted fails the run at its step.
    pub(super) never: Vec<String>,
}

/// The future of one async step over the SUT in `cell`: shared (`async fn(&self)`) or alone.
/// `None` when the SUT is held in a way this step cannot share.
pub(super) fn step_future<S: Scripted>(cell: &RefCell<S>, step: S::Step) -> Option<Pin<Box<dyn Future<Output = StepEnd> + '_>>> {
    if S::shares_sut(&step) {
        let g = cell.try_borrow().ok()?;
        Some(Box::pin(async move {
            let mut output: Option<Canon> = None;
            let mut items: Vec<Canon> = Vec::new();
            let mut labels: Vec<&'static str> = Vec::new();
            let r = {
                let mut sink = |em: Emission<'_>| match em {
                    Emission::Output(v) => output = Some(of(v)),
                    Emission::Item(v) => items.push(of(v)),
                    Emission::Label(l) => labels.push(l),
                    _ => {}
                };
                let mut emit = Emit::new(&mut sink);
                match g.perform_shared(&step, &mut emit) {
                    Some(f) => f.await.map_err(|e| of(&e)),
                    None => unreachable!("shares_sut said the verb shares the sut"),
                }
            };
            StepEnd::Done(r, output, items, labels)
        }))
    } else {
        let mut g = cell.try_borrow_mut().ok()?;
        Some(Box::pin(async move {
            let mut output: Option<Canon> = None;
            let mut items: Vec<Canon> = Vec::new();
            let mut labels: Vec<&'static str> = Vec::new();
            let r = {
                let mut sink = |em: Emission<'_>| match em {
                    Emission::Output(v) => output = Some(of(v)),
                    Emission::Item(v) => items.push(of(v)),
                    Emission::Label(l) => labels.push(l),
                    _ => {}
                };
                let mut emit = Emit::new(&mut sink);
                g.perform_async(&step, &mut emit).await.map_err(|e| of(&e))
            };
            StepEnd::Done(r, output, items, labels)
        }))
    }
}

/// An expectation that checks nothing: `{ .. }`, `{ $anything: true }`.
pub(crate) fn vacuous(y: &Y) -> bool {
    match y {
        Y::Mapping(m) => m.iter().all(|(k, v)| k.as_str() == Some("..") || (k.as_str() == Some("$anything") && v.as_bool() == Some(true))),
        _ => false,
    }
}

/// The run's armed state: dropped before the run finished, it fails the test.
pub(super) struct RunGuard {
    pub(super) source: String,
    pub(super) at: Rc<Cell<Option<usize>>>,
    pub(super) done: bool,
}
impl Drop for RunGuard {
    fn drop(&mut self) {
        if self.done || thread::panicking() {
            return;
        }
        let at = self.at.get().map_or_else(|| "before its first step".to_owned(), |i| format!("at steps[{i}]"));
        panic!(
            "{}",
            render(
                &self.source,
                &[(
                    FailureKind::Unchecked,
                    format!("the scenario's run was dropped {at} before it finished (a `select!` or a `timeout` that dropped it?): await the run to its end")
                )]
            )
        );
    }
}
