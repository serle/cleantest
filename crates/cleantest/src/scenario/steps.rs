//! The step loop of a run: each entry of the script performed in order (a checkpoint, a clock
//! advance, an `await:`, or a step of the SUT), then the end's wait for the steps in flight.

use core::{
    future::poll_fn,
    task::{Poll, Waker},
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use cleantest_contract::Scripted;
use serde_yaml_ng::{Mapping, Value as Y};
use worldports::Clock;

use crate::{
    FailureKind, Scenario,
    scenario::{
        drive::{Halt, Ran, refuse},
        load::{first_key, refs_in, resolve_refs},
        script::{Awaited, CLOCK_ADVANCE, Flight, NEXT_STEP, Script, StepWake},
        split_entry,
        step::{Run1, RunGuard, step_future},
        step_of, vacuous,
    },
    value::{of, parse_duration, show_duration, to_yaml},
};

/// One entry of the script, as the loop meets it: its index, its label in reports, its map and
/// its verb.
struct Here<'a> {
    i: usize,
    at: &'a str,
    map: Mapping,
    name: String,
}

/// What the loop does after one entry.
enum Flow {
    /// The entry ran: the checks after a step follow.
    Checked,
    /// The entry failed before it ran: the next entry follows, with no checks after it.
    Skipped,
    /// The script stops here; `left_path` when a typestate left the scripted path.
    Stop { left_path: bool },
}

impl<S: Scripted> Scenario<S> {
    /// Performs the script's entries in order, checking the invariants, relations and models
    /// after each.
    ///
    /// # Errors
    ///
    /// Returns a load error found at an entry: a checkpoint, a clock advance or a step that
    /// does not read.
    pub(super) async fn run_steps<'c>(&self, ctx: &Run1<'c, S>, steps: &[Y], awaited: bool, guard: &RunGuard, flights: &mut Vec<Flight<'c>>) -> Result<Ran, Halt> {
        let script = &ctx.script;
        let mut ran = Ran { left_path: false, first_fail: None };
        loop {
            let i = script.cursor.get();
            let Some(e) = steps.get(i) else { break };
            script.cursor.set(i + 1);
            guard.at.set(Some(i));
            let before = self.sh.failures.borrow().len();
            let (map, name, arg) = split_entry(e);
            // A checkpoint has one label, whatever reports at it (its own diff, a relation).
            let at = if name == "expect" { format!("steps[{i}] (checkpoint)") } else { format!("steps[{i}] `{name}`") };
            if name == "expect" && (map.contains_key("eventually") || map.contains_key("consistently")) {
                ctx.checks.set(ctx.checks.get() + 1);
                self.poll_checkpoint(i, &map, &arg, ctx, flights).await?;
            } else if name == "expect" && map.len() == 1 {
                if !vacuous(&arg) {
                    ctx.checks.set(ctx.checks.get() + 1);
                }
                if let Some(root) = self.read(ctx, &format!("steps[{i}] (checkpoint)"), "the checkpoint") {
                    self.diff(&format!("steps[{i}] (checkpoint)"), &format!("steps[{i}].expect"), &arg, &root, Some(&root));
                }
            } else if name == CLOCK_ADVANCE && map.len() <= 1 {
                self.advance_step(ctx, &at, &arg, flights).await?;
            } else if name == "await" {
                ctx.checks.set(ctx.checks.get() + 1);
                self.await_step(ctx, i, &arg, flights).await;
            } else {
                match self.run_step(ctx, Here { i, at: &at, map, name }, &arg, awaited, flights).await? {
                    Flow::Checked => {}
                    Flow::Skipped => continue,
                    Flow::Stop { left_path } => {
                        ran.left_path = left_path;
                        break;
                    }
                }
            }
            self.sh.failures.borrow_mut().append(&mut script.fails.borrow_mut());
            // Invariants and relations hold after every step, refused or not, after every advance
            // and at every completion; a relation is a path of the
            // report against a matcher, whose `$ref` may name another path of the same report.
            self.post_checks(ctx, &at);
            self.against_state(ctx, &at, flights.is_empty());
            if ran.first_fail.is_none()
                && self.sh.failures.borrow().len() > before
                && let Ok(g) = ctx.cell.try_borrow()
            {
                let st = serde_yaml_ng::to_string(&to_yaml(&of(&*g))).unwrap_or_default();
                ran.first_fail = Some((i, st));
            }
        }
        Ok(ran)
    }

    /// Moves the scenario's clock by the entry's duration (`clock.advance: 250ms`).
    ///
    /// # Errors
    ///
    /// Returns a load error when the argument is not a duration, or the advance would pass the
    /// last time a `Timestamp` holds.
    async fn advance_step<'c>(&self, ctx: &Run1<'c, S>, at: &str, arg: &Y, flights: &mut Vec<Flight<'c>>) -> Result<(), Halt> {
        let d = match arg.as_str().map(parse_duration) {
            Some(Ok(d)) => d,
            Some(Err(e)) => return Err(refuse(format!("at {at}: {e}"))),
            None => return Err(refuse(format!("at {at}: `{CLOCK_ADVANCE}:` takes a duration (`250ms`)"))),
        };
        if let Some(c) = &self.clock
            && Clock::now(c).checked_add(d).is_none()
        {
            return Err(refuse(format!("at {at}: {} from {} is past the last time a `Timestamp` holds", show_duration(d), Clock::now(c))));
        }
        ctx.against.advance(d);
        self.advance_by(d, ctx, flights).await;
        Ok(())
    }

    /// Waits, without moving the clock, until the step an `await:` names completes (by the
    /// clock, which only an earlier advance can have set going, or off it).
    async fn await_step<'c>(&self, ctx: &Run1<'c, S>, i: usize, arg: &Y, flights: &mut Vec<Flight<'c>>) {
        let Awaited::Flying(j) = ctx.script.await_state(i, arg) else { return };
        self.poll_flights(ctx, flights, None);
        if let Some(verb) = flights.iter().find(|f| f.index == j).map(|f| f.verb.clone()) {
            ctx.script.wait_note(&format!("steps[{i}] `await:` waits for steps[{j}] `{verb}`, in flight"));
            poll_fn(|cx| {
                self.poll_flights(ctx, flights, Some(cx.waker()));
                if flights.iter().any(|f| f.index == j) { Poll::Pending } else { Poll::Ready(()) }
            })
            .await;
        }
    }

    /// Performs one step of the SUT: its `$ref`s resolved, the models stepped beside it, then
    /// the step itself, which completes now or goes in flight.
    ///
    /// # Errors
    ///
    /// Returns a load error when the step does not read as a step of `S`.
    async fn run_step<'c>(&self, ctx: &Run1<'c, S>, here: Here<'_>, arg: &Y, awaited: bool, flights: &mut Vec<Flight<'c>>) -> Result<Flow, Halt> {
        let Here { i, at, ref map, ref name } = here;
        let names_now = self.ctx_names();
        let mut refs = vec![];
        refs_in(arg, &mut refs);
        let reads_report = refs.iter().any(|r| first_key(r).is_some_and(|k| !names_now.iter().any(|(n, _)| *n == k)));
        let root = if reads_report { self.read(ctx, at, "a `$ref` of a path of the report") } else { None };
        let arg = match resolve_refs(arg, &names_now, &ctx.refused_names.borrow(), root.as_ref()) {
            Ok(a) => a,
            Err(e) => {
                self.fail(FailureKind::Mismatch, format!("at {at}: {e}"));
                if let Some(n) = map.get("as").and_then(Y::as_str) {
                    ctx.refused_names.borrow_mut().push((n.to_owned(), i));
                }
                return Ok(Flow::Skipped);
            }
        };
        ctx.against.step(i, name, &arg);
        let step: S::Step = match step_of::<S>(name, arg) {
            Ok(s) => s,
            Err(e) => return Err(refuse(format!("at {at}: {e}"))),
        };
        // A typestate that left the scripted path (an earlier step's outcome differed
        // from the script) stops here, naming the state the value is in.
        if S::__TYPESTATE
            && let Ok(g) = ctx.cell.try_borrow()
            && let Err(e) = g.__here(&step)
        {
            drop(g);
            self.fail(FailureKind::Mismatch, format!("at {at}: {e}"));
            return Ok(Flow::Stop { left_path: true });
        }
        if awaited {
            Ok(self.fly(ctx, here, step, flights).await)
        } else {
            Ok(self.step_now(ctx, &here, &step))
        }
    }

    /// Starts an async step: it completes now and is settled, or goes in flight.
    async fn fly<'c>(&self, ctx: &Run1<'c, S>, here: Here<'_>, step: S::Step, flights: &mut Vec<Flight<'c>>) -> Flow {
        let Here { i, at, map, name } = here;
        let Some(fut) = step_future(ctx.cell, step) else {
            let holder = ctx.script.holder();
            self.fail(
                FailureKind::Mismatch,
                format!("at {at}: the step needs the sut alone (`&mut self`), while {holder} (in flight) uses it; a verb that runs beside a step in flight is an `async fn(&self)`"),
            );
            return Flow::Skipped;
        };
        let wake = Arc::new(StepWake {
            woken: AtomicBool::new(true),
            outer: Mutex::new(None),
        });
        let waker = Waker::from(wake.clone());
        let token = NEXT_STEP.fetch_add(1, Ordering::Relaxed);
        let mut fl = Flight {
            token,
            index: i,
            verb: name,
            map: map.clone(),
            fut,
            wake,
            waker,
        };
        match self.start_step(&mut fl).await {
            Some(end) => {
                // A named step that completed without waiting has completed: an `await:` of
                // it holds.
                if let Some(n) = map.get("as").and_then(Y::as_str) {
                    ctx.script.completed.borrow_mut().push(n.to_owned());
                }
                self.settle(ctx, i, at, &map, end);
            }
            None => {
                // Named by its `as:`, else (in reports) by its index and verb.
                let n = map.get("as").and_then(Y::as_str).unwrap_or_default().to_owned();
                ctx.script.flying.borrow_mut().push((n, i));
                flights.push(fl);
            }
        }
        Flow::Checked
    }

    /// Performs a sync step to its end, finishing the advance it went in flight inside.
    fn step_now(&self, ctx: &Run1<'_, S>, here: &Here<'_>, step: &S::Step) -> Flow {
        let Here { i, at, ref map, ref name } = *here;
        let script = &ctx.script;
        let token = NEXT_STEP.fetch_add(1, Ordering::Relaxed);
        let end = self.sync_step(script, ctx.cell, i, name, map, step, token);
        if let Some(n) = map.get("as").and_then(Y::as_str) {
            script.completed.borrow_mut().push(n.to_owned());
        }
        script.flying.borrow_mut().retain(|(_, j)| *j != i);
        script.held.borrow_mut().take();
        // A step that went in flight completed; finish the advance it was inside.
        if let Some(to) = script.advancing_to.get() {
            let clock = script.clock.clone().expect("invariant: an advance in progress was begun on the scenario's clock");
            while clock.fire_next(to) {}
            clock.end_advance(to);
            script.advancing_to.set(None);
        }
        match end {
            Some(end) => {
                self.settle(ctx, i, at, map, end);
                Flow::Checked
            }
            None => Flow::Stop { left_path: false },
        }
    }

    /// Ends the script: waits, without moving the clock, for every step in flight (each
    /// completes whenever it is woken, by the clock or off it, and its `out:` is checked then),
    /// then checks the end's `expect:` unless a typestate left the scripted path.
    pub(super) async fn end_checks<'c>(&self, ctx: &Run1<'c, S>, script: &Script, flights: &mut Vec<Flight<'c>>, left_path: bool) {
        self.sh.failures.borrow_mut().append(&mut script.fails.borrow_mut());
        self.poll_flights(ctx, flights, None);
        if !flights.is_empty() {
            let names: Vec<String> = flights.iter().map(|f| format!("steps[{}] `{}`", f.index, f.verb)).collect();
            script.wait_note(&format!("the scenario's end waits for {}, in flight", names.join(", ")));
            poll_fn(|cx| {
                self.poll_flights(ctx, flights, Some(cx.waker()));
                if flights.is_empty() { Poll::Ready(()) } else { Poll::Pending }
            })
            .await;
        }
        self.sh.failures.borrow_mut().append(&mut script.fails.borrow_mut());
        if let Some(w) = self.doc.get("expect").cloned().filter(|_| !left_path) {
            if !vacuous(&w) {
                ctx.checks.set(ctx.checks.get() + 1);
            }
            if let Some(root) = self.read(ctx, "the end", "`expect:`") {
                self.diff("", "expect", &w, &root, Some(&root));
            }
        }
    }
}
