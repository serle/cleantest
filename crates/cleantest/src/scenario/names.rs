//! The names a script gives and reads: `as:`, `await:` and `$ref`, checked before any step runs.

use core::cell::{Cell, RefCell};
use std::rc::Rc;

use cleantest_contract::Scripted;
use serde_yaml_ng::Value as Y;

use crate::{
    Scenario,
    scenario::{
        drive::{Halt, refuse},
        load::{first_key, refs_in},
        script::{CLOCK_ADVANCE, Script},
        split_entry,
    },
    support::short_type,
    value::{self, Canon, Seg, of, parse_path},
};

/// The steps, with each `await:`'s `out:` or `expect_error:` moved onto the step it names, and
/// where each moved: (the step, the `await:`).
type Moved = (Vec<Y>, Vec<(usize, usize)>);

impl<S: Scripted> Scenario<S> {
    /// Returns the steps and the script the run follows, after checking the names its steps
    /// give (`as:`) and read (`$ref`, `await:`), and `seed:`.
    ///
    /// # Errors
    ///
    /// Returns a load error when an `as:` name hides a path of the SUT's report or is never read,
    /// `seed:` reaches a type with no seed key, or an `await:` is malformed.
    pub(super) fn script(&self, sys: &S, made_clock: bool) -> Result<(Vec<Y>, Rc<Script>), Halt> {
        // An `as:` name never hides a path of the SUT's report (`$ref` reads both).
        let report_keys: Vec<String> = match of(sys) {
            Canon::Map(m) => m.iter().map(|(k, _)| k.to_string()).collect(),
            _ => vec![],
        };
        let steps = self.doc.get("steps").and_then(Y::as_sequence).cloned().unwrap_or_default();
        for (i, e) in steps.iter().enumerate() {
            if let Some(n) = e.get("as").and_then(Y::as_str)
                && report_keys.iter().any(|k| k == n)
            {
                return Err(refuse(format!(
                    "steps[{i}].as: `{n}` is also the sut's `{n}`, and `$ref: {n}…` would read the step's output instead of it: choose another name"
                )));
            }
        }
        // `seed:` reaches a type only through its declared seed key.
        if self.doc.contains_key("seed") && S::SEED.is_none() {
            return Err(refuse(format!(
                "seed: {} reads no seed (write `#[sut(seed = field)]`, or `const SEED` on a hand `impl Sut`)",
                short_type::<S>()
            )));
        }
        self.check_as_read(&steps)?;
        let (steps, await_at) = Self::move_awaited(steps)?;
        let value_reads = self.value_reads(&steps);
        let script = Rc::new(Script {
            await_at,
            value_reads,
            steps: steps.clone(),
            cursor: Cell::new(0),
            fails: RefCell::new(vec![]),
            clock: self.clock.clone(),
            made_clock,
            advancing_to: Cell::new(None),
            held: RefCell::new(None),
            completed: RefCell::new(vec![]),
            flying: RefCell::new(vec![]),
        });
        Ok((steps, script))
    }

    /// Checks that each `as:` name on a step with no `out:` or `expect_error:` is read by a later
    /// `$ref` or `await:` (or by `expect:`/`relations:`): one nothing reads would check nothing,
    /// and is not a way to waive the output check.
    fn check_as_read(&self, steps: &[Y]) -> Result<(), Halt> {
        for (i, e) in steps.iter().enumerate() {
            let Some(n) = e.get("as").and_then(Y::as_str) else { continue };
            if e.get("out").is_some() || e.get("expect_error").is_some() {
                continue;
            }
            let mut reads = vec![];
            for later in &steps[i + 1..] {
                refs_in(later, &mut reads);
                if let Some(a) = later.get("await").and_then(Y::as_str) {
                    reads.push(a.to_owned());
                }
            }
            for k in ["expect", "relations"] {
                if let Some(y) = self.doc.get(k) {
                    refs_in(y, &mut reads);
                }
            }
            let read = reads.iter().any(|r| matches!(parse_path(r).ok().and_then(|p| p.into_iter().next()), Some(Seg::Key(k)) if k == n));
            if !read {
                return Err(refuse(format!(
                    "steps[{i}] `as: {n}` is never read: no later `$ref` or `await:` names it; to leave the output unchecked on purpose, write `out: {{ $anything: true }}`"
                )));
            }
        }
        Ok(())
    }

    /// Moves each `await:`'s `out:` or `expect_error:` onto the step it names. `await:` checks
    /// that a step completed, not its value: the step's outcome may sit on the `await:` instead
    /// (checked when the step completes, reported at the `await:`), and a value only an `await:`
    /// names is unchecked.
    fn move_awaited(mut steps: Vec<Y>) -> Result<Moved, Halt> {
        let mut await_at: Vec<(usize, usize)> = vec![];
        for k in 0..steps.len() {
            let Some(n) = steps[k].get("await").and_then(Y::as_str).map(str::to_owned) else { continue };
            let entry = steps[k].as_mapping().cloned().unwrap_or_default();
            if let Some(extra) = entry.keys().filter_map(Y::as_str).find(|x| !["await", "out", "expect_error"].contains(x)) {
                return Err(refuse(format!(
                    "steps[{k}] `await: {n}`: `{extra}:` is not a key of an `await:`; it takes `out:` or `expect_error:` for the step it names"
                )));
            }
            // An `await:` names a step written before it.
            let Some(j) = steps[..k].iter().position(|e| e.get("as").and_then(Y::as_str) == Some(n.as_str())) else {
                return Err(refuse(format!(
                    "steps[{k}] `await: {n}`: no earlier step is named `{n}` (`as: {n}`); an `await:` comes after the step it names"
                )));
            };
            if !entry.contains_key("out") && !entry.contains_key("expect_error") {
                continue;
            }
            if let Some(w) = ["out", "expect_error"].into_iter().find(|w| steps[j].get(*w).is_some()) {
                let on = await_at
                    .iter()
                    .find(|(s, _)| *s == j)
                    .map_or_else(|| format!("steps[{j}] has its `{w}:` already"), |(_, a)| format!("steps[{a}] `await: {n}` checks its `{w}:` already"));
                return Err(refuse(format!("steps[{k}] `await: {n}`: {on}; a step's outcome is checked once, on the step or on one `await:`")));
            }
            if let Some(Y::Mapping(m)) = steps.get_mut(j) {
                for w in ["out", "expect_error"] {
                    if let Some(v) = entry.get(w) {
                        m.insert(Y::from(w), v.clone());
                    }
                }
            }
            await_at.push((j, k));
        }
        Ok((steps, await_at))
    }

    /// Returns the names whose value a later `$ref` (or `expect:`/`relations:`) reads.
    fn value_reads(&self, steps: &[Y]) -> Vec<String> {
        let mut reads = vec![];
        for e in steps {
            refs_in(e, &mut reads);
        }
        for k in ["expect", "relations"] {
            if let Some(y) = self.doc.get(k) {
                refs_in(y, &mut reads);
            }
        }
        reads
            .iter()
            .filter_map(|r| match parse_path(r).ok().and_then(|p| p.into_iter().next()) {
                Some(Seg::Key(k)) => Some(k),
                _ => None,
            })
            .collect()
    }

    /// Checks that each `$ref` in a step's argument names something: an `as:` name, or a
    /// top-level key of the built SUT's report.
    ///
    /// # Errors
    ///
    /// Returns a load error naming the first `$ref` that names nothing, before `steps[0]` runs.
    pub(super) fn check_refs(sys: &S, steps: &[Y]) -> Result<(), Halt> {
        let root = of(sys);
        let given: Vec<&str> = steps.iter().filter_map(|e| e.get("as").and_then(Y::as_str)).collect();
        for (i, e) in steps.iter().enumerate() {
            let (_, verb, arg) = split_entry(e);
            if ["expect", "await", CLOCK_ADVANCE].contains(&verb.as_str()) {
                continue;
            }
            let mut refs = vec![];
            refs_in(&arg, &mut refs);
            for r in refs {
                let Some(first) = first_key(&r) else { continue };
                if !given.contains(&first.as_str()) && value::at(&root, &[Seg::Key(first.clone())]).is_none() {
                    return Err(refuse(format!(
                        "at steps[{i}] `{verb}`: `$ref: {r}` names nothing: no step gives the name `{first}` with `as:` (the names are: {}), and the sut's report has no `{first}`",
                        if given.is_empty() { "none".to_owned() } else { given.join(", ") }
                    )));
                }
            }
        }
        Ok(())
    }
}
