//! Mode 1's clock and checks: advancing the clock, settling a step, the checks after it, and
//! a checkpoint that polls.

use core::{
    future::poll_fn,
    mem,
    task::{Context, Poll, Waker},
    time::Duration,
};
use std::sync::{PoisonError, atomic::Ordering};

use cleantest_contract::Scripted;
use serde_yaml_ng::{Mapping, Value as Y};
use worldports::Clock;

use crate::{
    DEFAULT_EVERY, FailureKind, Scenario, cover,
    error::Error,
    poll::MAX_SAMPLES,
    scenario::{
        script::{Flight, StepEnd},
        step::{Run1, relation_at, tagged},
        vacuous,
    },
    value,
    value::{Canon, Ctx, compare, of, parse_duration, parse_path, show_duration, yaml_text},
};
impl<S: Scripted> Scenario<S> {
    /// Moves the scenario's clock forward by `d`: every deadline due, in order, each woken step
    /// and task run to quiescence, completions settled and relations checked as they happen.
    pub(super) async fn advance_by<'c>(&self, d: Duration, ctx: &Run1<'c, S>, flights: &mut Vec<Flight<'c>>) {
        let clock = self.clock.clone().expect("invariant: load refuses a `clock.advance:` step in a scenario without a clock");
        let to = Clock::now(&clock) + d;
        match &self.sim {
            Some(sim) => {
                let mut adv = Box::pin(sim.advance(d));
                poll_fn(|cx| {
                    self.poll_flights(ctx, flights, Some(cx.waker()));
                    adv.as_mut().poll(cx)
                })
                .await;
                self.poll_flights(ctx, flights, None);
            }
            None => {
                clock.begin_advance();
                loop {
                    self.poll_flights(ctx, flights, None);
                    if !clock.fire_next(to) {
                        break;
                    }
                }
                clock.end_advance(to);
            }
        }
    }

    /// Polls every woken step in flight until none is woken, and settles each that completes.
    pub(super) fn poll_flights<'c>(&self, ctx: &Run1<'c, S>, flights: &mut Vec<Flight<'c>>, outer: Option<&Waker>) {
        loop {
            let mut progressed = false;
            let mut k = 0;
            while k < flights.len() {
                let f = &mut flights[k];
                if let Some(o) = outer {
                    *f.wake.outer.lock().unwrap_or_else(PoisonError::into_inner) = Some(o.clone());
                }
                if !f.wake.woken.swap(false, Ordering::AcqRel) {
                    k += 1;
                    continue;
                }
                progressed = true;
                let waker = f.waker.clone();
                let token = f.token;
                match tagged(self.clock.as_ref(), token, || f.fut.as_mut().poll(&mut Context::from_waker(&waker))) {
                    Poll::Pending => k += 1,
                    Poll::Ready(end) => {
                        // The step's future (and any hold it has on the sut) ends here.
                        let Flight { index, verb, map, .. } = flights.remove(k);
                        let name = map.get("as").and_then(Y::as_str).map(str::to_owned);
                        ctx.script.flying.borrow_mut().retain(|(_, j)| *j != index);
                        if let Some(n) = &name {
                            ctx.script.completed.borrow_mut().push(n.clone());
                        }
                        let at = format!("steps[{index}] `{verb}` (completed at {})", ctx.script.now());
                        self.settle(ctx, index, &at, &map, end);
                        self.post_checks(ctx, &at);
                    }
                }
            }
            if !progressed {
                return;
            }
        }
    }

    /// Checks a step's outcome against its entry: `expect_error:`, `out:`, `as:`, and the rule
    /// that a step's output is checked.
    pub(super) fn settle(&self, ctx: &Run1<'_, S>, i: usize, at: &str, map: &Mapping, end: StepEnd) {
        let (r, output, items, labels) = match end {
            StepEnd::Done(r, o, it, l) => (r, o, it, l),
            StepEnd::Held => return,
        };
        // Judged before the models' comparison, so a forbidden label is the step's first failure
        // and gives a drawn case its signature.
        for m in cover::judge::<S>(at, &labels, &ctx.never) {
            self.fail(FailureKind::Coverage, m);
        }
        let item_count = items.len();
        let mut output = output;
        if output.is_some() && item_count > 0 {
            self.fail(
                FailureKind::Mismatch,
                format!("at {at}: the step returned an output and emitted {item_count} items; a step has one `out:`, so it does one or the other"),
            );
        }
        if output.is_none() && item_count > 0 {
            output = Some(Canon::List(items));
        }
        let refused = r.is_err();
        // Under `.against`, each model's outcome is the step's expectation: a refusal or
        // an output the model shares needs no `expect_error:` or `out:`.
        let modelled = match ctx.against.settle(i, at, r.as_ref().err(), output.as_ref()) {
            Some(msgs) => {
                ctx.checks.set(ctx.checks.get() + 1);
                for m in msgs {
                    self.fail(FailureKind::Disagrees, m);
                }
                true
            }
            None => false,
        };
        // The entry the outcome's checks are written on: the step, or the `await:` naming it.
        let on = ctx.script.await_at.iter().find(|(j, _)| *j == i).map_or(i, |(_, k)| *k);
        match (r, map.get("expect_error")) {
            (Ok(()), Some(w)) => self.fail(FailureKind::NotRefused, format!("at {at}: expected refusal {}, got success", yaml_text(w))),
            (Err(e), Some(w)) => {
                ctx.checks.set(ctx.checks.get() + 1);
                self.diff(at, &format!("steps[{on}].expect_error"), w, &e, None);
            }
            (Err(_), None) if modelled => {}
            (Err(e), None) => self.fail(FailureKind::Refused, format!("at {at}: refused with {}, and no `expect_error:` expected it", value::show_value(&e))),
            (Ok(()), None) => {}
        }
        match map.get("out") {
            Some(w) => {
                if !vacuous(w) {
                    ctx.checks.set(ctx.checks.get() + 1);
                }
                self.diff(at, &format!("steps[{on}].out"), w, output.as_ref().unwrap_or(&Canon::Null), None);
            }
            None if modelled => {}
            None if item_count > 0 => {
                self.fail(
                    FailureKind::Unchecked,
                    format!("at {at}: emitted {item_count} items, and nothing checks them: add `out:` (`out: {{ $anything: true }}` waives it)"),
                );
            }
            None if !refused && output.is_some() && !map.contains_key("as") => {
                let v = output.as_ref().expect("invariant: the match guard checked `output.is_some()`");
                self.fail(
                    FailureKind::Unchecked,
                    format!("at {at}: returned {v}, and nothing checks it: add `out:` (`out: {{ $anything: true }}` waives it), or name it with `as:` and read it with a later `$ref`"),
                );
            }
            None if !refused
                && let Some(v) = &output
                && let Some(n) = map.get("as").and_then(Y::as_str)
                && !ctx.script.value_reads.iter().any(|r| r == n) =>
            {
                self.fail(
                    FailureKind::Unchecked,
                    format!("at {at}: returned {v}, and nothing checks it: `await: {n}` checks that the step completed, not its value; add `out:` to the step or to its `await:` (`out: {{ $anything: true }}` waives it), or read it with a later `$ref: {n}`"),
                );
            }
            None => {}
        }
        if let Some(n) = map.get("as").and_then(Y::as_str) {
            match (refused, output) {
                (false, Some(v)) => self.sh.names.borrow_mut().push((n.to_owned(), v)),
                _ => ctx.refused_names.borrow_mut().push((n.to_owned(), i)),
            }
        }
    }

    /// Under `.against`, the SUT's state after a step against each model's, once no step is in
    /// flight (a step in flight has not finished changing it).
    pub(super) fn against_state(&self, ctx: &Run1<'_, S>, at: &str, settled: bool) {
        if !ctx.against.active() || !settled {
            return;
        }
        let Ok(g) = ctx.cell.try_borrow() else { return };
        let st = of(&*g);
        drop(g);
        ctx.checks.set(ctx.checks.get() + 1);
        for m in ctx.against.state(at, &st) {
            self.fail(FailureKind::Disagrees, m);
        }
    }

    /// The checks on the built SUT, before any step: `invariants:` alone, since a relation
    /// relates the values steps produce.
    pub(super) fn start_checks(&self, ctx: &Run1<'_, S>) {
        if let Ok(g) = ctx.cell.try_borrow() {
            self.invariants_hold(ctx, &g, "sut");
        }
    }

    /// Records each of the scenario's invariants that does not hold of `g`, at `at`. An
    /// invariant is reported once, where it first broke, as a relation is: one cause, one line.
    fn invariants_hold(&self, ctx: &Run1<'_, S>, g: &S, at: &str) {
        for n in &ctx.invariants {
            let key = format!("invariant {n}");
            if ctx.broken.borrow().contains(&key) {
                continue;
            }
            let mut why = String::new();
            let held = match S::LIFTED_INVARIANTS.iter().find(|i| i.0 == n) {
                Some((_, check)) => check(g, &mut why),
                None => g.check_part_invariant(n, &mut why).unwrap_or(true),
            };
            if !held {
                let why = if why.is_empty() { String::new() } else { format!(": {why}") };
                self.fail(FailureKind::Invariant, format!("at {at}: invariant {n} broke{why}"));
                ctx.broken.borrow_mut().push(key);
            }
        }
    }

    /// The checks after a step, an advance or a completion: `invariants:`, then `relations:`.
    /// While a step in flight holds the sut alone (`&mut self`) they cannot read it: they are
    /// deferred to the next point where they can, and that point's label says which points
    /// they stand for.
    pub(super) fn post_checks(&self, ctx: &Run1<'_, S>, at: &str) {
        if ctx.invariants.is_empty() && ctx.relations.is_empty() {
            return;
        }
        let Ok(g) = ctx.cell.try_borrow() else {
            let short = at.split(" (").next().unwrap_or(at).to_owned();
            ctx.deferred.borrow_mut().push(short);
            return;
        };
        let deferred = mem::take(&mut *ctx.deferred.borrow_mut());
        let at = if deferred.is_empty() {
            at.to_owned()
        } else {
            format!("{at}; checks deferred from {} while a step in flight held the sut", deferred.join(", "))
        };
        self.invariants_hold(ctx, &g, &at);
        if ctx.relations.is_empty() {
            return;
        }
        let root = of(&*g);
        drop(g);
        // A relation is reported once, at the first point it broke: one cause, one line.
        for (p, w) in &ctx.relations {
            if ctx.broken.borrow().contains(p) {
                continue;
            }
            let segs = parse_path(p).unwrap_or_default();
            let before = self.sh.failures.borrow().len();
            match value::at(&root, &segs) {
                Some(v) => self.diff(&relation_at(&at), p, w, v, Some(&root)),
                None => self.fail(
                    FailureKind::Mismatch,
                    format!("at {}: {p}: expected a value, got nothing (no such path in the sut's report)", relation_at(&at)),
                ),
            }
            if self.sh.failures.borrow().len() > before {
                ctx.broken.borrow_mut().push(p.clone());
            }
        }
    }

    /// The SUT's report, or the step in flight that holds it alone.
    pub(super) fn read(&self, ctx: &Run1<'_, S>, at: &str, what: &str) -> Option<Canon> {
        match ctx.cell.try_borrow() {
            Ok(g) => Some(of(&*g)),
            Err(_) => {
                let holder = ctx.script.holder();
                self.fail(
                    FailureKind::Mismatch,
                    format!("at {at}: {what} reads the sut, which {holder} (in flight, `&mut self`) holds alone until it completes"),
                );
                None
            }
        }
    }

    /// A checkpoint with `eventually:` or `consistently:`: sample the sut's report,
    /// advance the scenario's clock by `every`, and sample again, on simulated time.
    pub(super) async fn poll_checkpoint<'c>(&self, i: usize, map: &Mapping, want: &Y, ctx: &Run1<'c, S>, flights: &mut Vec<Flight<'c>>) -> Result<(), Error> {
        let (kind, cfg) = match (map.get("eventually"), map.get("consistently")) {
            (Some(c), None) => ("eventually", c),
            (None, Some(c)) => ("consistently", c),
            _ => return Err(Error::Clock(format!("steps[{i}]: a checkpoint polls `eventually:` or `consistently:`, not both"))),
        };
        let Some(cfg) = cfg.as_mapping() else {
            return Err(Error::Clock(format!("steps[{i}].{kind}: a map, `{{ within: 2s, every: 10ms }}`")));
        };
        let (win_key, allowed): (&str, &[&str]) = if kind == "eventually" {
            ("within", &["within", "every"])
        } else {
            ("during", &["during", "every"])
        };
        for k in cfg.keys().filter_map(Y::as_str) {
            if !allowed.contains(&k) {
                return Err(Error::Clock(format!("steps[{i}].{kind}: `{k}:` is not a key; expected {}", allowed.join(", "))));
            }
        }
        let dur = |k: &str| -> Result<Option<Duration>, Error> {
            match cfg.get(k) {
                None => Ok(None),
                Some(y) => y
                    .as_str()
                    .map(|s| parse_duration(s).map_err(Error::from))
                    .unwrap_or_else(|| Err(Error::Clock(format!("`{k}:` takes a duration (`250ms`)"))))
                    .map(Some)
                    .map_err(|e| e.at(format!("steps[{i}].{kind}.{k}"))),
            }
        };
        let window = dur(win_key)?.ok_or_else(|| Error::Clock(format!("steps[{i}].{kind}: `{win_key}:` is required")))?;
        let every = dur("every")?.unwrap_or(DEFAULT_EVERY);
        if every.is_zero() {
            return Err(Error::Clock(format!("steps[{i}].{kind}.every: must be more than 0: it is the simulated time between samples")));
        }
        if window.as_nanos() / every.as_nanos() > MAX_SAMPLES {
            return Err(Error::Clock(format!(
                "steps[{i}].{kind}: {} every {} is more than {} samples: raise `every`",
                show_duration(window),
                show_duration(every),
                MAX_SAMPLES
            )));
        }
        let clock = self.clock.clone().ok_or_else(|| Error::Clock(format!("steps[{i}]: no clock")))?;
        let names = self.ctx_names();
        let ms = self.sh.matchers.borrow().clone();
        let start = Clock::now(&clock);
        let mut n = 0u32;
        let path = format!("steps[{i}].expect");
        let at = format!("steps[{i}] (checkpoint, {kind})");
        loop {
            let Some(root) = self.read(ctx, &at, "the checkpoint") else { return Ok(()) };
            n += 1;
            let mut d = vec![];
            compare(
                &path,
                want,
                &root,
                &Ctx {
                    names: &names,
                    root: Some(&root),
                    matchers: &ms,
                },
                &mut d,
            );
            let t = Clock::now(&clock) - start;
            let took = show_duration(t);
            if kind == "eventually" {
                if d.is_empty() {
                    return Ok(());
                }
                if t >= window {
                    for m in d {
                        let m = match m.rfind(", got ") {
                            Some(k) => format!("{} within {}, last got {} after {n} samples ({took})", &m[..k], show_duration(window), &m[k + 6..]),
                            None => m,
                        };
                        self.fail(FailureKind::Mismatch, format!("at {at}: {m}"));
                    }
                    return Ok(());
                }
            } else {
                if !d.is_empty() {
                    for m in d {
                        let m = match m.rfind(", got ") {
                            Some(k) => format!("{} during {}, got {} at sample {n} ({took} in)", &m[..k], show_duration(window), &m[k + 6..]),
                            None => m,
                        };
                        self.fail(FailureKind::Mismatch, format!("at {at}: {m}"));
                    }
                    return Ok(());
                }
                if t >= window {
                    return Ok(());
                }
            }
            let step = every.min(window.saturating_sub(t));
            self.advance_by(step, ctx, flights).await;
        }
    }
}
