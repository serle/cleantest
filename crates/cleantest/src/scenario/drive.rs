//! Mode 1's one pass over the steps: the refusals at its start, the SUT built, the script
//! checked, then the steps run and the end checked.

use core::cell::{Cell, RefCell};
use std::{mem::take, rc::Rc};

use cleantest_contract::{__private::typestate::WalkError, Scripted, WorldError};
use serde_yaml_ng::Value as Y;

use crate::{
    Failure, FailureKind, Scenario,
    against::Sides,
    cover::Cover,
    error::Error,
    failure::{WorldKeep, render, render_with},
    scenario::{
        run::Outcome,
        script::{Flight, Script},
        step::{Run1, RunGuard},
    },
    support::short_type,
};

/// Why a run ends before its first step.
pub(super) enum Halt {
    /// A load error: the run fails with it.
    Load(Error),
    /// A `requires:` the host lacks: the run is skipped and passes.
    Skipped,
    /// The start refused: the run fails with this report.
    Refused(Failure),
}

impl From<Error> for Halt {
    fn from(e: Error) -> Self {
        Self::Load(e)
    }
}

impl From<WorldError> for Halt {
    fn from(e: WorldError) -> Self {
        Self::Load(e.into())
    }
}

impl From<WalkError> for Halt {
    fn from(e: WalkError) -> Self {
        Self::Load(e.into())
    }
}

/// Returns a load error found when the run starts.
pub(super) fn refuse(msg: impl Into<String>) -> Halt {
    Halt::Load(Error::Start(msg.into()))
}

/// What the run starts from: the built SUT, the checks it makes, the script and the models.
pub(super) struct Plan<S> {
    pub(super) sys: S,
    pub(super) invariants: Vec<String>,
    pub(super) relations: Vec<(String, Y)>,
    pub(super) never: Vec<String>,
    pub(super) steps: Vec<Y>,
    pub(super) script: Rc<Script>,
    pub(super) sides: Sides,
}

impl<S: Scripted> Scenario<S> {
    /// Runs the scenario's steps once: its start's refusals first, then every step, then the
    /// end's checks; returns its failures and the value its steps left.
    pub(super) async fn drive(mut self, awaited: bool) -> Outcome<S> {
        self.armed = false;
        // Armed until the run ends: a run dropped part-way fails the test.
        let mut guard = RunGuard {
            source: self.source.clone(),
            at: Rc::new(Cell::new(None)),
            done: false,
        };
        let plan = match self.prepare().await {
            Ok(p) => p,
            Err(h) => {
                guard.done = true;
                return self.halted(h);
            }
        };
        let Plan {
            sys,
            invariants,
            relations,
            never,
            steps,
            script,
            sides,
        } = plan;
        let cell = RefCell::new(sys);
        let ctx = Run1 {
            against: sides,
            cell: &cell,
            script: script.clone(),
            invariants,
            relations,
            broken: RefCell::default(),
            deferred: RefCell::new(vec![]),
            refused_names: RefCell::new(vec![]),
            checks: Cell::new(0),
            never,
        };
        ctx.checks
            .set(usize::from(!ctx.invariants.is_empty()) + usize::from(!ctx.relations.is_empty()) + usize::from(!ctx.never.is_empty()));
        // The invariants are checked on the built SUT before any step: one false from the
        // start is reported at `sut`, where it broke. With no step, the relations are too.
        if steps.is_empty() {
            self.post_checks(&ctx, "sut");
        } else {
            self.start_checks(&ctx);
        }
        // Under `.against`, the starts agree before any step: a model that reads `sut:`
        // differently disagrees here, not at the first step that shows it.
        self.against_state(&ctx, "sut", true);
        let mut flights: Vec<Flight<'_>> = vec![];
        let ran = match self.run_steps(&ctx, &steps, awaited, &guard, &mut flights).await {
            Ok(r) => r,
            Err(h) => {
                guard.done = true;
                return self.halted(h);
            }
        };
        self.end_checks(&ctx, &script, &mut flights, ran.left_path).await;
        drop(flights);
        let checks = ctx.checks.get();
        drop(ctx);
        // The SUT goes before the world's end checks, so a call its `Drop` makes (a publisher
        // waking its waiters) is in the record `expect_declined:` reads. A value handed back
        // (`run_into`) lives on in the test.
        let sys = cell.into_inner();
        let sys = if self.hands_over { Some(sys) } else { self.drop_sut(sys) };
        let refused_checked = self.world_end();
        if checks == 0 && !refused_checked && !self.hands_over && self.sh.failures.borrow().is_empty() {
            self.fail(
                FailureKind::Unchecked,
                "this scenario checks nothing: give it an `expect:`, a checkpoint (`- expect: …`), an `out:` or `expect_error:` on a step, `relations:`, `expect_declined:` or `expect_sites:`, or declare invariants on the type (`expect: { .. }` checks nothing)".into(),
            );
        }
        guard.done = true;
        let f = take(&mut *self.sh.failures.borrow_mut());
        match f.first() {
            None => {
                self.world_close();
                (Ok(()), sys)
            }
            Some(&(kind, _)) => (
                Err(Failure {
                    kind,
                    report: self.with_world(render_with(&self.source, &f, ran.first_fail.as_ref().map(|(i, s)| (*i, s.as_str())))),
                    lines: f.clone(),
                    // The world is kept if the failure is (the test fails with it), and removed
                    // if a `try_run` test takes it and passes.
                    world: self.world.get().cloned().map(WorldKeep::new),
                }),
                sys,
            ),
        }
    }

    /// Checks everything the run's start refuses, builds the SUT and checks its script, in the
    /// order a reader meets them in the scenario.
    async fn prepare(&mut self) -> Result<Plan<S>, Halt> {
        self.check_start().await?;
        self.check_requires()?;
        let invariants = self.invariant_names()?;
        let relations = self.relations()?;
        // One run has no batch to count a goal over, so only `never:` applies here.
        let never = match Cover::read::<S>(&self.doc, false) {
            Ok(c) => c.never,
            Err(e) => return Err(refuse(e.to_string())),
        };
        let from_code = self.start.is_some();
        let sys = self.build_sut()?;
        let made_clock = self.tie_to_world(&sys)?;
        let (steps, script) = self.script(&sys, made_clock)?;
        Self::check_refs(&sys, &steps)?;
        if S::__TYPESTATE {
            self.walk(&sys, &steps)?;
        }
        // `.against`: each model built from the same `sut:`, before the first step.
        let sides = Sides::new(short_type::<S>(), &self.against, &self.doc, from_code)?;
        Ok(Plan {
            sys,
            invariants,
            relations,
            never,
            steps,
            script,
            sides,
        })
    }

    /// Returns the outcome of a run that ended before its first step.
    fn halted(&self, h: Halt) -> Outcome<S> {
        match h {
            Halt::Load(e) => {
                let msg = e.to_string();
                (
                    Err(Failure {
                        kind: FailureKind::Load,
                        report: render(&self.source, &[(FailureKind::Load, msg.clone())]),
                        lines: vec![(FailureKind::Load, msg)],
                        world: None,
                    }),
                    None,
                )
            }
            Halt::Skipped => (Ok(()), None),
            Halt::Refused(f) => (Err(f), None),
        }
    }
}

/// How the steps ended.
pub(super) struct Ran {
    /// A typestate left the scripted path: the end's `expect:` is not checked.
    pub(super) left_path: bool,
    /// The first step that failed, and the SUT's state after it.
    pub(super) first_fail: Option<(usize, String)>,
}
