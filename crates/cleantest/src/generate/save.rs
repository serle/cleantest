//! The saver: a failing case written back as an ordinary scenario, with the model's outputs as
//! `out:` on every step, a checkpoint at the failing step, and the model's final report as
//! `expect:`, so it replays with no model and no generator.

use cleantest_contract::Scripted;
use serde_yaml_ng::{Mapping, Value as Y};

use crate::{
    against::{Model, Said},
    cover,
    scenario::split_entry,
    support::short_type,
    value::{Canon, parse_duration, to_yaml},
};

/// The keys of the generated file the saved one keeps: what builds and checks the SUT.
const KEPT: &[&str] = &["sut", "world", "invariants", "relations", "requires"];

/// The first model's run over a case: each entry's outcome (none for a clock advance), its
/// report after each entry, and at the end.
pub(super) struct Trace {
    pub(super) said: Vec<Option<Said>>,
    pub(super) after: Vec<Canon>,
    pub(super) end: Canon,
}

/// Runs the first model alone over `steps`; `None` with no model, or when it cannot perform them.
/// A `$ref` to a named step reads the model's own output of that step.
pub(super) fn trace(models: &[Model], doc: &Mapping, steps: &[Y]) -> Option<Trace> {
    let mut side = models.first()?.build(doc).ok()?;
    let mut named: Vec<(String, Y)> = vec![];
    let mut said = vec![];
    let mut after = vec![];
    for e in steps {
        let (map, verb, arg) = split_entry(e);
        if verb == super::grammar::CLOCK_ADVANCE {
            side.advance(arg.as_str().and_then(|s| parse_duration(s).ok())?);
            said.push(None);
        } else {
            let s = side.step(&verb, resolve(&arg, &named)).ok()?;
            if let (Some(n), None, Some(o)) = (map.get("as").and_then(Y::as_str), &s.refusal, &s.out) {
                named.push((n.to_owned(), to_yaml(o)));
            }
            said.push(Some(s));
        }
        after.push(side.state());
    }
    Some(Trace { said, after, end: side.state() })
}

/// `y` with each `{ $ref: name }` replaced by the named output.
fn resolve(y: &Y, named: &[(String, Y)]) -> Y {
    match y {
        Y::Mapping(m) if m.len() == 1 => match m.get("$ref").and_then(Y::as_str) {
            Some(n) => named.iter().find(|(k, _)| k == n).map_or_else(|| y.clone(), |(_, v)| v.clone()),
            None => Y::Mapping(m.iter().map(|(k, v)| (k.clone(), resolve(v, named))).collect()),
        },
        Y::Mapping(m) => Y::Mapping(m.iter().map(|(k, v)| (k.clone(), resolve(v, named))).collect()),
        Y::Sequence(s) => Y::Sequence(s.iter().map(|v| resolve(v, named)).collect()),
        other => other.clone(),
    }
}

/// The saved scenario of a failing case of `S`: `type:`, `meta:` (how it was found, and its
/// signature once the replay gives it), the generated file's `sut:` and checks, the steps with
/// the model's outcomes, a checkpoint after `failing` (the step the case first failed at), and
/// the model's final report as `expect:`. With no model, each step's output is waived
/// (`out: { $anything: true }`): the type's invariants are the checks.
pub(super) fn saved_doc<S: Scripted>(doc: &Mapping, steps: &[Y], trace: Option<&Trace>, failing: Option<usize>, seed: u64) -> Mapping {
    let mut out = Mapping::new();
    out.insert(Y::from("type"), Y::from(short_type::<S>()));
    let mut meta = Mapping::new();
    meta.insert(Y::from("found_by"), Y::from("generate"));
    meta.insert(Y::from("seed"), Y::from(seed));
    meta.insert(Y::from("signature"), Y::from(""));
    out.insert(Y::from("meta"), Y::Mapping(meta));
    for k in KEPT {
        if let Some(v) = doc.get(*k) {
            out.insert(Y::from(*k), v.clone());
        }
    }
    // The saved case must fail at a `never:` label as the drawn case did, so it keeps the list.
    if let Some(c) = cover::never_only(doc) {
        out.insert(Y::from("cover"), c);
    }
    out.insert(Y::from("steps"), Y::Sequence(case_steps(steps, trace, failing)));
    if let Some(t) = trace {
        out.insert(Y::from("expect"), to_yaml(&t.end));
    }
    out
}

/// The steps of a case with each one's expected outcome: the model's (`out:` or `expect_error:`),
/// or, with no model, a waived output. With `failing`, a checkpoint of the model's report follows
/// that step.
pub(super) fn case_steps(steps: &[Y], trace: Option<&Trace>, failing: Option<usize>) -> Vec<Y> {
    let mut out = vec![];
    for (k, e) in steps.iter().enumerate() {
        let (map, verb, arg) = split_entry(e);
        if verb == super::grammar::CLOCK_ADVANCE {
            out.push(e.clone());
            continue;
        }
        let mut m = Mapping::new();
        m.insert(Y::from(verb.as_str()), arg);
        if let Some(n) = map.get("as") {
            m.insert(Y::from("as"), n.clone());
        }
        match trace.and_then(|t| t.said.get(k)).and_then(Option::as_ref) {
            Some(Said { refusal: Some(r), .. }) => {
                m.insert(Y::from("expect_error"), to_yaml(r));
            }
            Some(Said { out: Some(o), .. }) => {
                m.insert(Y::from("out"), to_yaml(o));
            }
            Some(_) => {}
            None if trace.is_none() => {
                let mut any = Mapping::new();
                any.insert(Y::from("$anything"), Y::from(true));
                m.insert(Y::from("out"), Y::Mapping(any));
            }
            None => {}
        }
        out.push(if m.len() == 1 && m.values().next().is_some_and(Y::is_null) {
            Y::from(verb.as_str())
        } else {
            Y::Mapping(m)
        });
        if failing == Some(k)
            && let Some(st) = trace.and_then(|t| t.after.get(k))
        {
            let mut cp = Mapping::new();
            cp.insert(Y::from("expect"), to_yaml(st));
            out.push(Y::Mapping(cp));
        }
    }
    out
}
