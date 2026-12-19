//! Loading: the file's checks at load (names, `$ref`s, entries, refused patterns) and each step's argument.

use core::{
    any::type_name,
    cell::{Cell, RefCell},
    marker::PhantomData,
    panic::Location,
};
use std::cell::OnceCell;

use cleantest_contract::{__private, Scripted};
use serde_yaml_ng::{Mapping, Value as Y};

use crate::{
    Scenario, Sim,
    error::Error,
    fluent::Shared,
    kernel::require_kernel,
    ledger::checks_made,
    scenario::{
        Steps,
        keys::{LATER_STEPS, RESERVED_FAMILIES, check_world, in_sim, later_key},
        script::CLOCK_ADVANCE,
        world_clock,
    },
    support::{de, short_name},
    value,
    value::{Canon, Seg, parse_path, render_path, to_yaml, yaml_text},
    world::{check_expect_sites, check_refused_patterns, env_as_written},
};
/// The keys of a step entry that are not its verb.
pub(super) const ENTRY_KEYS: &[&str] = &["out", "expect_error", "as", "eventually", "consistently"];

#[track_caller]
pub(crate) fn load<S>(source: String, text: &str, who: Steps) -> Result<Scenario<S>, Error> {
    require_kernel();
    let at = Location::caller();
    let keys = who.keys();
    let doc: Y = serde_yaml_ng::from_str(text)?;
    let Y::Mapping(mut doc) = doc else {
        return Err(Error::Document("a scenario is a mapping of keys".into()));
    };
    env_as_written(text, &mut doc)?;
    if who == Steps::InCode
        && let Some(e) = __private::later_env()
    {
        return Err(Error::Document(e.to_string()));
    }
    for k in doc.keys() {
        let k = k.as_str().unwrap_or_default();
        if let Some(e) = later_key(k) {
            return Err(Error::Document(e));
        }
        if !keys.contains(&k) {
            let hint = match (who == Steps::InCode, k) {
                (false, "types") => ": `types:` is read by `s.build(..)`, a test that performs its steps in code (`Scenario::from_yaml`)",
                (false, "checks") => ": `checks:` names the checks a test makes in code (`s.check(name, &v)`); in steps as data, a checkpoint is `- expect: …` among the steps",
                (_, "clock") => ": the clock is a part of the world: `world: { clock: { at: 0 } }`",
                (_, "files") => ": the test's files are the world's: `world: { fs: { files: { /etc/x.toml: \"…\" } } }`",
                (_, "cluster") => ": several machines are read by `cleantest::several::Cluster::from_yaml`",
                (_, "kind") => ": the type cross-check key is `type:`",
                (true, "invariants" | "relations") => ": it needs `T::scenario` (steps as data); in code, check it with `s.expect(..)`",
                (true, "skip" | "requires") => ": a test in code skips with `return cleantest::skip(\"why\")`",
                (true, "generate") => ": a test whose steps are code cannot draw them; `generate:` draws the steps of a scenario of steps as data (`T::scenario`)",
                (true, "type") => ": it needs the runner to drive the steps; it is a key of `T::scenario` (steps as data)",
                _ => "",
            };
            let mode = if who == Steps::InCode {
                "scenario whose steps are code (`Scenario::from_yaml`)"
            } else {
                "scenario of steps as data (`T::scenario`)"
            };
            return Err(Error::Document(format!("`{k}:` is not a key of a {mode}{hint}; expected one of {}", keys.join(", "))));
        }
    }
    check_names(&doc)?;
    check_entries(&doc)?;
    check_world(&doc)?;
    check_refused_patterns(&doc)?;
    check_expect_sites(&doc)?;
    // A refusal by its variant alone has one form, `{ V: { .. } }`: `$variant` there is a second.
    if let Some(Y::Sequence(steps)) = doc.get("steps") {
        for (i, e) in steps.iter().enumerate() {
            if let Some(Y::Mapping(w)) = e.get("expect_error")
                && let Some(v) = w.get("$variant")
            {
                let v = v.as_str().unwrap_or("V");
                return Err(Error::Document(format!(
                    "steps[{i}].expect_error: a refusal by its variant alone is written `{{ {v}: {{ .. }} }}` (any fields, none included), not `$variant`"
                )));
            }
        }
    }
    // Every operator, before anything runs: an unknown or retired one, or `$anything` /
    // `$absent` with a value, is a load error naming its path.
    for (k, v) in &doc {
        // `generate.steps` holds generators, not matching operators: its own grammar checks it.
        if k.as_str() != Some("types") && k.as_str() != Some("generate") {
            value::check_operators(v, &yaml_text(k))?;
        }
    }
    let clock = world_clock(&doc)?;
    // Inside a `#[sim_test]`, a mode-2 scenario's clock is the sim's: one timeline, which only
    // the sim advances (so its tasks run between samples).
    let clock = in_sim(clock, who)?;
    let clock_at = clock.as_ref().map(|c| c.wall_now_unobserved());
    if who == Steps::InCode {
        let steps = doc.get("steps").and_then(Y::as_sequence).cloned().unwrap_or_default();
        for (i, e) in steps.iter().enumerate() {
            let (_, name, _) = split_entry(e);
            if name == "await" {
                return Err(Error::Document(format!(
                    "steps[{i}] `await:`: a test that performs its steps in code completes each step before the next, so nothing is in flight to await; remove the entry"
                )));
            }
            if name == "expect"
                && let Y::Mapping(m) = e
                && let Some(k) = ["eventually", "consistently"].into_iter().find(|k| m.contains_key(*k))
            {
                return Err(Error::Document(format!(
                    "steps[{i}] `{k}:`: a checkpoint of a test that performs its steps in code is the state the test hands over once (`s.checkpoint(&state)`), so it cannot poll; poll in code with `s.expect_{k}(..)`"
                )));
            }
            if name == CLOCK_ADVANCE && Sim::current().is_some() {
                return Err(Error::Document(format!(
                    "steps[{i}] `clock.advance:`: inside a `#[sim_test]` the sim moves the clock, so its tasks run as it moves: remove the entry and write `sim.advance(..).await` where the script reaches it"
                )));
            }
            if who == Steps::InCode && name == "expect" && i > 0 && steps[..i].iter().all(|p| split_entry(p).1 == CLOCK_ADVANCE) {
                return Err(Error::Document(format!(
                    "steps[{i}]: a checkpoint right after the script's opening `clock.advance:` entries: in code the test builds the checkpoint's value before handing it over, so it would read the clock before the advance; put the first step before the advance, or run the script as steps as data (`T::scenario`), where the runner reads the state itself"
                )));
            }
            if who == Steps::InCode
                && clock.is_none()
                && let Some(e) = needs_clock(&doc)
            {
                return Err(Error::Document(e));
            }
        }
    }
    Ok(Scenario {
        source,
        at,
        doc,
        next: Cell::new(0),
        sh: Shared::default(),
        finished: Cell::new(false),
        performed: RefCell::new(vec![]),
        armed: true,
        steps: who,
        awaited: false,
        hands_over: false,
        made_at: checks_made(),
        load_error: None,
        clock,
        world: OnceCell::new(),
        sim: None,
        clock_at,
        start: None,
        read_names: RefCell::new(vec![]),
        against: vec![],
        world_at: Cell::new(None),
        parked: false,
        _s: PhantomData,
    })
}

/// The `as:` names of the steps, in order. A duplicate, or a `$ref` to a name a later step
/// gives, is a load error.
pub(super) fn check_names(doc: &Mapping) -> Result<(), Error> {
    let steps = doc.get("steps").and_then(Y::as_sequence).cloned().unwrap_or_default();
    let mut given: Vec<(String, usize)> = vec![];
    for (i, e) in steps.iter().enumerate() {
        if let (_, verb, Y::Mapping(m)) = split_entry(e)
            && verb == CLOCK_ADVANCE
            && m.keys().any(|k| k.as_str().is_some_and(|k| k.starts_with('$')))
        {
            return Err(Error::Step(format!("steps[{i}] `{CLOCK_ADVANCE}`: the duration is not drawn: write the duration (`250ms`)")));
        }
        if let Some(n) = e.get("as") {
            let n = n.as_str().ok_or_else(|| Error::Step(format!("steps[{i}].as: a name is a word")))?;
            if ["expect", "await", "clock", "sut", "out", "as", "expect_error", "eventually", "consistently"].contains(&n) {
                return Err(Error::Step(format!("steps[{i}].as: `{n}` is a word of the scenario language; choose another name")));
            }
            if let Some((_, j)) = given.iter().find(|(g, _)| g == n) {
                return Err(Error::Step(format!("steps[{i}].as: `{n}` is already the name of steps[{j}]; a name is given once")));
            }
            given.push((n.to_owned(), i));
        }
    }
    for (i, e) in steps.iter().enumerate() {
        let mut refs = vec![];
        refs_in(e, &mut refs);
        for r in refs {
            let first = match parse_path(&r).ok().and_then(|p| p.into_iter().next()) {
                Some(Seg::Key(k)) => k,
                _ => continue,
            };
            if let Some((_, j)) = given.iter().find(|(g, _)| *g == first)
                && *j >= i
            {
                return Err(Error::Step(format!(
                    "steps[{i}]: `$ref: {r}` names `{first}`, which steps[{j}] gives, at or after this step; a name is used after the step that gives it"
                )));
            }
        }
    }
    Ok(())
}

/// The first key of a `$ref` path (`m1` of `m1.mark`).
pub(super) fn first_key(r: &str) -> Option<String> {
    match parse_path(r).ok().and_then(|p| p.into_iter().next()) {
        Some(Seg::Key(k)) => Some(k),
        _ => None,
    }
}

pub(super) fn refs_in(y: &Y, out: &mut Vec<String>) {
    match y {
        Y::Mapping(m) => {
            for (k, v) in m {
                if k.as_str() == Some("$ref") {
                    if let Some(s) = v.as_str() {
                        out.push(s.to_owned());
                    }
                } else {
                    refs_in(v, out);
                }
            }
        }
        Y::Sequence(s) => s.iter().for_each(|v| refs_in(v, out)),
        _ => {}
    }
}

/// Replace each `{ $ref: path }` with the value it names, for a step's argument.
pub(super) fn resolve_refs(y: &Y, names: &[(String, Canon)], refused: &[(String, usize)], root: Option<&Canon>) -> Result<Y, Error> {
    match y {
        Y::Mapping(m) if m.len() == 1 && m.contains_key("$ref") => {
            let p = m.get("$ref").and_then(Y::as_str).ok_or_else(|| Error::Ref("`$ref` takes a path".into()))?;
            let segs = parse_path(p)?;
            let Seg::Key(first) = &segs[0] else {
                return Err(Error::Ref(format!("`$ref: {p}` starts with a name")));
            };
            if let Some((_, j)) = refused.iter().find(|(n, _)| n == first) {
                return Err(Error::Ref(format!("`$ref: {p}`: `{first}` names steps[{j}], which was refused and produced nothing")));
            }
            let Some((_, v)) = names.iter().find(|(n, _)| n == first) else {
                // Not a name: a path into the SUT's current report.
                if let Some(v) = root.and_then(|root| value::at(root, &segs)) {
                    return Ok(to_yaml(v));
                }
                let have: Vec<_> = names.iter().map(|(n, _)| n.as_str()).collect();
                return Err(Error::Ref(format!(
                    "`$ref: {p}` names nothing: no `as:` name `{first}` (the names are: {}), and no such path in the report",
                    have.join(", ")
                )));
            };
            let v = value::at(v, &segs[1..]).ok_or_else(|| Error::Ref(format!("`$ref: {p}`: `{first}` has no `{}`", render_path(&segs[1..]))))?;
            Ok(to_yaml(v))
        }
        Y::Mapping(m) => {
            let mut o = Mapping::new();
            for (k, v) in m {
                o.insert(k.clone(), resolve_refs(v, names, refused, root)?);
            }
            Ok(Y::Mapping(o))
        }
        Y::Sequence(s) => s.iter().map(|v| resolve_refs(v, names, refused, root)).collect::<Result<_, _>>().map(Y::Sequence),
        y => Ok(y.clone()),
    }
}

/// An entry's verb, its argument and its other keys. A dotted verb `feed.publish: x` is the
/// composite's `{ feed: { publish: x } }`.
/// A scenario that polls or advances needs a clock: `world.clock` (or, for mode 1, `.run_in(&sim)`).
pub(super) fn needs_clock(doc: &Mapping) -> Option<String> {
    for (i, e) in doc.get("steps").and_then(Y::as_sequence).into_iter().flatten().enumerate() {
        let (map, name, _) = split_entry(e);
        for k in ["eventually", "consistently"] {
            if map.contains_key(k) {
                return Some(format!(
                    "steps[{i}]: `{k}:` polls on the scenario's clock, and the scenario's world declares no clock; add `world: {{ clock: {{ at: 0 }} }}` (or an RFC 3339 time)"
                ));
            }
        }
        if name == CLOCK_ADVANCE {
            return Some(format!(
                "steps[{i}]: `{CLOCK_ADVANCE}:` moves the scenario's clock, and the scenario's world declares no clock; add `world: {{ clock: {{ at: 0 }} }}` (or an RFC 3339 time)"
            ));
        }
    }
    None
}

/// Checks the reserved keys: a step entry's `allocs:` and `of:`, and the check names `logs`,
/// `metrics` and `allocs` under `checks:`. Refused, so that they can be given a meaning without
/// changing a scenario that passes today.
///
/// # Errors
///
/// Returns [`Error::Step`] naming the first reserved key or check name.
pub(super) const RESERVED_ENTRY_KEYS: &[(&str, &str)] = &[
    ("allocs", "it would name a count of allocations, which cleantest does not make"),
    ("of", "it would name a child, and children are started in code"),
];
pub(super) const RESERVED_CHECKS: &[(&str, &str)] = &[("logs", "the world's logs"), ("metrics", "the world's metrics"), ("allocs", "a count of allocations")];

/// Why `verb` is refused as a step of a reserved family, whatever the type's verbs: `None` when
/// it is not one, or is `clock.advance`.
pub(super) fn reserved_step(verb: &str) -> Option<String> {
    let (prefix, what) = RESERVED_FAMILIES.iter().find(|(p, _)| verb.starts_with(p))?;
    (verb != CLOCK_ADVANCE).then(|| format!("`{verb}` is reserved: the `{prefix}` steps are for {what}, and no type's verb may take them: do it in code, or name the verb differently"))
}

/// Each step entry, before the type is consulted: one verb (or entry word) and only the keys a
/// step takes beside it; no reserved key; no step of a reserved family; and no reserved
/// check name. Both modes.
pub(super) fn check_entries(doc: &Mapping) -> Result<(), Error> {
    let steps = doc.get("steps").and_then(Y::as_sequence).cloned().unwrap_or_default();
    for (i, e) in steps.iter().enumerate() {
        let keys: Vec<&str> = match e {
            Y::Mapping(m) => m.keys().filter_map(Y::as_str).collect(),
            Y::String(s) => vec![s.as_str()],
            _ => continue,
        };
        if let Some((k, why)) = keys.iter().find_map(|k| RESERVED_ENTRY_KEYS.iter().find(|(r, _)| r == k)) {
            return Err(Error::Step(format!("steps[{i}] `{k}:` is reserved, as a key and as a verb ({why}): name the verb differently")));
        }
        let verbs: Vec<&str> = keys.iter().copied().filter(|k| !ENTRY_KEYS.contains(k)).collect();
        if let [verb, extra @ ..] = verbs.as_slice() {
            if let Some(e) = reserved_step(verb) {
                return Err(Error::Step(format!("steps[{i}]: {e}")));
            }
            if !extra.is_empty() {
                return Err(Error::Step(format!(
                    "steps[{i}] `{verb}`: {} beside it {} not a key of a step; a step is one verb, with {} beside it",
                    extra.iter().map(|k| format!("`{k}:`")).collect::<Vec<_>>().join(", "),
                    if extra.len() == 1 { "is" } else { "are" },
                    ENTRY_KEYS.iter().map(|k| format!("`{k}:`")).collect::<Vec<_>>().join(", ")
                )));
            }
        }
    }
    if let Some(Y::Mapping(c)) = doc.get("checks")
        && let Some((k, why)) = c.keys().filter_map(Y::as_str).find_map(|k| RESERVED_CHECKS.iter().find(|(r, _)| *r == k))
    {
        return Err(Error::Document(format!("checks.{k}: the name is reserved ({why}); name the check differently")));
    }
    Ok(())
}

pub(crate) fn split_entry(e: &Y) -> (Mapping, String, Y) {
    match e {
        Y::String(s) => (Mapping::new(), s.clone(), Y::Null),
        Y::Mapping(m) => {
            let name = m.keys().filter_map(Y::as_str).find(|k| !ENTRY_KEYS.contains(k)).unwrap_or_default().to_owned();
            let arg = m.get(name.as_str()).cloned().unwrap_or(Y::Null);
            (m.clone(), name, arg)
        }
        _ => (Mapping::new(), String::new(), Y::Null),
    }
}

/// A step of `S` from its verb and argument. A verb of several arguments takes a map of their
/// names or a list in their order (one grammar for both modes); an unknown verb is named with
/// the verbs `S` has; serde's words for the generated step type are not shown.
pub(crate) fn step_of<S: Scripted>(verb: &str, arg: Y) -> Result<S::Step, Error> {
    // A reserved family is checked first, in both modes.
    if let Some(e) = reserved_step(verb) {
        return Err(Error::Document(e));
    }
    // A method of the type that is not a verb: why.
    if let Some(why) = S::__not_a_verb(verb) {
        return Err(Error::Document(why));
    }
    let names = S::verb_names();
    if !names.is_empty() && !names.iter().any(|n| n == verb) {
        let ty = type_name::<S>();
        let ty = short_name(ty);
        let later = if LATER_STEPS.contains(&verb) {
            format!(" (`{verb}` is done in code, with `w.child(..)`)")
        } else {
            String::new()
        };
        return Err(Error::Step(format!("unknown step `{verb}`{later}; {ty}'s steps: {}", names.join(", "))));
    }
    let params = S::verb_params(verb);
    let arg = match (params, arg) {
        (Some(ps), Y::Sequence(items)) if ps.len() >= 2 => {
            if items.len() != ps.len() {
                return Err(Error::Step(format!(
                    "`{verb}` takes {} arguments ({}), by name or as a list in that order; got a list of {}",
                    ps.len(),
                    ps.join(", "),
                    items.len()
                )));
            }
            Y::Mapping(ps.iter().map(|p| Y::from(*p)).zip(items).collect())
        }
        (_, a) => a,
    };
    de(step_yaml(verb, arg))
        .map_err(|e| {
            if e.to_string().contains("there are no variants") {
                let ty = type_name::<S>();
                let ty = short_name(ty);
                return format!("`{verb}`: {ty}'s `#[sut]` block marks no method `#[verb]`, so it has no steps (a case type): its scenarios take `sut:` and `expect:`, and no `steps:`");
            }
            let what = match params {
                Some(ps) if ps.len() >= 2 => format!("`{verb}`'s arguments ({}: a map of these names, or a list in this order)", ps.join(", ")),
                Some([p]) => format!("`{verb}`'s argument `{p}`"),
                _ => format!("`{verb}`"),
            };
            clean_serde(&e.to_string(), &what)
        })
        .map_err(Error::Step)
}

/// serde's message with the generated step type's name replaced by what the reader wrote.
pub(super) fn clean_serde(e: &str, what: &str) -> String {
    let mut out = e.to_owned();
    for pat in ["expected struct variant ", "expected tuple variant ", "expected newtype variant ", "expected unit variant "] {
        if let Some(i) = out.find(pat) {
            let rest = &out[i + pat.len()..];
            let end = rest.find(|c: char| c.is_whitespace() || c == ',').unwrap_or(rest.len());
            out = format!("{}expected {what}{}", &out[..i], &rest[end..]);
        }
    }
    out
}

pub(super) fn step_yaml(verb: &str, arg: Y) -> Y {
    let mut parts = verb.rsplit('.');
    let last = parts.next().unwrap_or_default();
    let mut y = if arg.is_null() {
        Y::String(last.to_owned())
    } else {
        let mut m = Mapping::new();
        m.insert(Y::from(last), arg);
        Y::Mapping(m)
    };
    for part in parts {
        let mut m = Mapping::new();
        m.insert(Y::from(part), y);
        y = Y::Mapping(m);
    }
    y
}
