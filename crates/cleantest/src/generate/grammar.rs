//! The `generate:` block: the step distribution as data, its generators, and the checks made on
//! it before any case is drawn.

use core::str::FromStr;

use cleantest_contract::{__private::parse_size, Scripted};
use serde_yaml_ng::{Mapping, Value as Y};

use crate::{
    error::Error,
    scenario::{split_entry, step_of},
};

/// The verb that moves the scenario's clock: drawn like any step, its duration from a generator.
pub(super) const CLOCK_ADVANCE: &str = "clock.advance";

/// The keys of `generate:`.
const KEYS: &[&str] = &["steps", "len", "strict"];

/// The generators, the one place each is valid.
pub(super) const GENERATORS: &[&str] = &["$int", "$size", "$one_of", "$handle"];

/// A `generate:` block, read and checked.
pub(super) struct Spec {
    pub(super) entries: Vec<Entry>,
    /// Steps per case, `lo..hi` (`hi` excluded).
    pub(super) len: (usize, usize),
    /// Whether the health checks fail the test (the default) or write a ledger line.
    pub(super) strict: bool,
}

/// One entry of `generate.steps`: a verb, its argument with generators in it, its weight.
pub(super) struct Entry {
    pub(super) verb: String,
    /// The argument as written; each generator in it is a slot, filled in the order a walk of
    /// the value meets it.
    pub(super) arg: Y,
    pub(super) slots: Vec<Gen>,
    pub(super) weight: u32,
    /// `as: $new`: the step's output is a new handle, named `h0`, `h1`, … in order.
    pub(super) names_new: bool,
}

/// A generator: what a slot draws.
#[derive(Clone, Debug)]
pub(super) enum Gen {
    /// `{ $int: a..b }`: an integer in `a..b`.
    Int(i64, i64),
    /// `{ $size: 4k..2m }`: a size in bytes in the range.
    Size(u64, u64),
    /// `{ $one_of: [x, y, …] }`: one of the values.
    OneOf(Vec<Y>),
    /// `{ $handle: q }`: a live handle's name; `consume: true` beside it ends the handle (read
    /// from the template when the slot is filled).
    Handle,
}

/// Reads `generate:` for a scenario of `S`.
pub(super) fn parse<S: Scripted>(doc: &Mapping) -> Result<Spec, Error> {
    let Some(Y::Mapping(g)) = doc.get("generate") else {
        return Err(Error::Generate(
            "generate: a mapping: `steps:` (the step distribution), `len:` (steps per case, `0..24`), and `strict:` (optional)".into(),
        ));
    };
    if let Some(k) = g.keys().filter_map(Y::as_str).find(|k| !KEYS.contains(k)) {
        return Err(Error::Generate(format!("generate.{k}: not a key of `generate:`; expected one of {}", KEYS.join(", "))));
    }
    let len = match g.get("len") {
        Some(Y::String(s)) => range::<usize>(s).filter(|(lo, hi)| lo < hi),
        _ => None,
    }
    .ok_or_else(|| Error::Generate("generate.len: the steps per case, a range `lo..hi` with `lo < hi` (`0..24`; `hi` excluded)".into()))?;
    let strict = match g.get("strict") {
        None => true,
        Some(Y::Bool(b)) => *b,
        Some(_) => {
            return Err(Error::Generate(
                "generate.strict: `true` (the default: a batch that fails a health check fails the test) or `false` (a ledger line)".into(),
            ));
        }
    };
    let Some(Y::Sequence(steps)) = g.get("steps") else {
        return Err(Error::Generate("generate.steps: the step distribution, a list of entries (`- push: { $int: 0..100 }`, `- pop`)".into()));
    };
    if steps.is_empty() {
        return Err(Error::Generate("generate.steps: an empty list draws nothing; give at least one entry".into()));
    }
    if S::verb_names().iter().any(|v| v == "weight") {
        return Err(Error::Generate(
            "generate: the type has a verb `weight`, and `weight:` is generate's own key in an entry (how often it is drawn); rename the verb to generate its scenarios".into(),
        ));
    }
    let entries = steps.iter().enumerate().map(|(k, e)| entry::<S>(k, e)).collect::<Result<_, _>>()?;
    Ok(Spec { entries, len, strict })
}

fn entry<S: Scripted>(k: usize, e: &Y) -> Result<Entry, Error> {
    let at = format!("generate.steps[{k}]");
    let (map, verb, arg) = match e {
        Y::String(_) => split_entry(e),
        Y::Mapping(m) => {
            if let Some(x) = m.keys().filter_map(Y::as_str).find(|x| ["out", "expect_error", "eventually", "consistently"].contains(x)) {
                return Err(Error::Generate(format!(
                    "{at}: `{x}:` is a check, and a drawn step is checked against the model (`.against`), not written: an entry is a verb with an optional `weight:` and `as: $new`"
                )));
            }
            let verbs: Vec<&str> = m.keys().filter_map(Y::as_str).filter(|x| !["weight", "as"].contains(x)).collect();
            if verbs.len() != 1 {
                return Err(Error::Generate(format!(
                    "{at}: an entry is one verb, with an optional `weight:` and `as: $new`; found {}",
                    verbs.join(", ")
                )));
            }
            let verb = verbs[0].to_owned();
            let arg = m.get(verbs[0]).cloned().unwrap_or(Y::Null);
            (m.clone(), verb, arg)
        }
        _ => {
            return Err(Error::Generate(format!(
                "{at}: an entry is a verb (`- pop`) or a map of a verb and its argument (`- push: {{ $int: 0..100 }}`)"
            )));
        }
    };
    if ["expect", "await"].contains(&verb.as_str()) {
        return Err(Error::Generate(format!("{at}: `{verb}:` is not drawn: a generated case is checked against the model after every step")));
    }
    let weight = match map.get("weight") {
        None => 1,
        Some(Y::Number(n)) => n
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .filter(|w| *w > 0)
            .ok_or_else(|| Error::Generate(format!("{at}.weight: a whole number from 1")))?,
        Some(_) => return Err(Error::Generate(format!("{at}.weight: a whole number from 1 (how often the entry is drawn, relative to the others)"))),
    };
    let names_new = match map.get("as") {
        None => false,
        Some(Y::String(s)) if s == "$new" => true,
        Some(_) => {
            return Err(Error::Generate(format!(
                "{at}.as: in `generate.steps` an entry names its output `as: $new`, and the generator names it `h0`, `h1`, … in order"
            )));
        }
    };
    let mut slots = vec![];
    collect(&arg, &format!("{at}.{verb}"), &mut slots)?;
    if verb == CLOCK_ADVANCE {
        if slots.iter().any(|g| matches!(g, Gen::Int(..) | Gen::Size(..) | Gen::Handle)) {
            return Err(Error::Generate(format!(
                "{at}: `clock.advance:` draws a duration, and an integer has no unit: write `{{ $one_of: [1ms, 250ms, 2s] }}`"
            )));
        }
    } else if !slots.iter().any(|g| matches!(g, Gen::Handle)) {
        // The entry's first draw, read as the type reads a step, so an unknown verb or a wrong
        // argument is a load error naming the entry, not a failure of every case.
        let first: Vec<Y> = slots.iter().map(first_value).collect();
        let mut it = first.into_iter();
        let arg = fill(&arg, &mut it, &mut |_, _| None);
        step_of::<S>(&verb, arg).map_err(|e| e.at(at.clone()))?;
    }
    Ok(Entry { verb, arg, slots, weight, names_new })
}

/// The generators in `y`, in the order [`fill`] meets them; any other `$` key is refused.
fn collect(y: &Y, at: &str, out: &mut Vec<Gen>) -> Result<(), Error> {
    match y {
        Y::Mapping(m) => {
            if let Some(g) = generator(m, at)? {
                out.push(g);
                return Ok(());
            }
            for (k, v) in m {
                let key = k.as_str().unwrap_or_default();
                if key.starts_with('$') {
                    return Err(Error::Generate(format!(
                        "{at}: `{key}` is a matching operator, valid only outside `generate.steps`; inside it a value is drawn by a generator: {}",
                        GENERATORS.join(", ")
                    )));
                }
                collect(v, &format!("{at}.{key}"), out)?;
            }
            Ok(())
        }
        Y::Sequence(s) => s.iter().enumerate().try_for_each(|(i, v)| collect(v, &format!("{at}[{i}]"), out)),
        _ => Ok(()),
    }
}

/// The generator `m` is, if it is one.
fn generator(m: &Mapping, at: &str) -> Result<Option<Gen>, Error> {
    let Some(key) = m.keys().filter_map(Y::as_str).find(|k| GENERATORS.contains(k)) else {
        return Ok(None);
    };
    let v = m.get(key).cloned().unwrap_or(Y::Null);
    let extra = |allowed: &[&str]| m.keys().filter_map(Y::as_str).find(|k| *k != key && !allowed.contains(k)).map(str::to_owned);
    if let Some(x) = extra(if key == "$handle" { &["consume"] } else { &[] }) {
        return Err(Error::Generate(format!(
            "{at}: `{x}` beside `{key}`; a generator is one key{}",
            if key == "$handle" { " (and `consume: true`)" } else { "" }
        )));
    }
    let g = match key {
        "$int" => v.as_str().and_then(range::<i64>).filter(|(a, b)| a < b).map(|(a, b)| Gen::Int(a, b)),
        "$size" => v
            .as_str()
            .and_then(|s| s.split_once(".."))
            .and_then(|(a, b)| Some((parse_size(a)?, parse_size(b)?)))
            .filter(|(a, b)| a < b)
            .map(|(a, b)| Gen::Size(a, b)),
        "$one_of" => v.as_sequence().filter(|l| !l.is_empty()).map(|l| Gen::OneOf(l.clone())),
        _ => match m.get("consume") {
            None | Some(Y::Bool(_)) => Some(Gen::Handle),
            Some(_) => None,
        },
    };
    let shape = match key {
        "$int" => "`{ $int: a..b }`, integers with a < b (b excluded)",
        "$size" => "`{ $size: 4k..2m }`, sizes with the first below the second (the second excluded)",
        "$one_of" => "`{ $one_of: [x, y, …] }`, a list of one value or more",
        _ => "`{ $handle: name }`, with `consume: true` when the step ends the handle",
    };
    g.map(Some).ok_or_else(|| Error::Generate(format!("{at}: {shape}")))
}

fn range<T: FromStr>(s: &str) -> Option<(T, T)> {
    let (a, b) = s.split_once("..")?;
    Some((a.trim().parse().ok()?, b.trim().parse().ok()?))
}

/// The value a slot draws first (its simplest): the low end, the first of a list.
pub(super) fn first_value(g: &Gen) -> Y {
    match g {
        Gen::Int(a, _) => Y::from(*a),
        Gen::Size(a, _) => Y::from(*a),
        Gen::OneOf(l) => l[0].clone(),
        Gen::Handle => Y::from(0),
    }
}

/// `y` with each generator replaced by the next drawn value; a `$handle` slot's value goes
/// through `handle` (its drawn pick and `consume`), which names the live handle it stands for.
pub(super) fn fill(y: &Y, vals: &mut impl Iterator<Item = Y>, handle: &mut dyn FnMut(&Y, bool) -> Option<Y>) -> Y {
    match y {
        Y::Mapping(m) => {
            if let Some(key) = m.keys().filter_map(Y::as_str).find(|k| GENERATORS.contains(k)) {
                let v = vals.next().unwrap_or(Y::Null);
                if key == "$handle" {
                    let consume = m.get("consume").and_then(Y::as_bool).unwrap_or(false);
                    return handle(&v, consume).unwrap_or(Y::Null);
                }
                return v;
            }
            Y::Mapping(m.iter().map(|(k, v)| (k.clone(), fill(v, vals, handle))).collect())
        }
        Y::Sequence(s) => Y::Sequence(s.iter().map(|v| fill(v, vals, handle)).collect()),
        other => other.clone(),
    }
}
