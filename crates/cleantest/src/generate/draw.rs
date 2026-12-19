//! Drawing: the proptest strategy a `generate:` block becomes, and the case a draw stands for.
//!
//! A draw is a list of raw steps, each an entry's index and its slots' values; proptest draws
//! and shrinks that list (deleting steps, simplifying values). The case is made from it by
//! [`materialise`], which names handles in order and drops a step whose `$handle` finds no live
//! handle, so every list proptest tries, shrunk or not, is a script that names only handles an
//! earlier step made.

use proptest::{
    collection::vec,
    prelude::*,
    sample::select,
    strategy::{BoxedStrategy, Just, Union},
};
use serde_yaml_ng::{Mapping, Value as Y};

use super::grammar::{Gen, Spec, fill};

/// One drawn step: the entry it is drawn from, and its slots' values.
pub(super) type Raw = (usize, Vec<Y>);

/// The strategy of a whole case: between `len.0` and `len.1 - 1` steps, each drawn from the
/// entries by weight.
pub(super) fn strategy(spec: &Spec) -> BoxedStrategy<Vec<Raw>> {
    let entries: Vec<(u32, BoxedStrategy<Raw>)> = spec
        .entries
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let slots: Vec<BoxedStrategy<Y>> = e.slots.iter().map(slot).collect();
            (e.weight, slots.prop_map(move |v| (i, v)).boxed())
        })
        .collect();
    let one = Union::new_weighted(entries);
    vec(one, spec.len.0..spec.len.1).boxed()
}

/// What one generator draws. The range comes first, so a shrink moves a value towards the low
/// end; the ends (and `a + 1`, and 2^53 + 1, the first integer an `f64` misreads) are drawn
/// often.
fn slot(g: &Gen) -> BoxedStrategy<Y> {
    match g {
        Gen::Int(a, b) => {
            let (a, b) = (*a, *b);
            let mut alts: Vec<(u32, BoxedStrategy<Y>)> = vec![(6, (a..b).prop_map(Y::from).boxed())];
            let mut edges = vec![a, b - 1];
            if a + 1 < b {
                edges.push(a + 1);
            }
            let wide = (1_i64 << 53) + 1;
            if a <= wide && wide < b {
                edges.push(wide);
            }
            edges.dedup();
            alts.extend(edges.into_iter().map(|e| (1, Just(Y::from(e)).boxed())));
            Union::new_weighted(alts).boxed()
        }
        Gen::Size(a, b) => {
            let (a, b) = (*a, *b);
            let mut alts: Vec<(u32, BoxedStrategy<Y>)> = vec![(6, (a..b).prop_map(Y::from).boxed())];
            let mut edges = vec![a, b - 1];
            edges.extend((0..64).map(|k| 1_u64 << k).filter(|p| (a..b).contains(p)));
            edges.dedup();
            alts.extend(edges.into_iter().map(|e| (1, Just(Y::from(e)).boxed())));
            Union::new_weighted(alts).boxed()
        }
        Gen::OneOf(l) => select(l.clone()).boxed(),
        Gen::Handle => any::<u32>().prop_map(Y::from).boxed(),
    }
}

/// A case, as steps of a scenario.
pub(super) struct Drawn {
    pub(super) steps: Vec<Y>,
    /// Which entry each step was drawn from.
    pub(super) entries: Vec<usize>,
}

/// The case a draw stands for: each step's argument filled, handles named `h0`, `h1`, … as
/// their steps are drawn, a `$handle` given a live name (dropping the step when none is live),
/// and an `as:` name no later step reads left off (a name nothing reads is a load error).
pub(super) fn materialise(spec: &Spec, raw: &[Raw]) -> Drawn {
    let mut live: Vec<String> = vec![];
    let mut next = 0;
    let mut steps = vec![];
    let mut entries = vec![];
    for (k, vals) in raw {
        let e = &spec.entries[*k];
        let mut missing = false;
        let mut it = vals.iter().cloned();
        let arg = fill(&e.arg, &mut it, &mut |pick, consume| {
            if live.is_empty() {
                missing = true;
                return None;
            }
            let i = usize::try_from(pick.as_u64().unwrap_or(0)).unwrap_or(0) % live.len();
            let name = if consume { live.remove(i) } else { live[i].clone() };
            let mut r = Mapping::new();
            r.insert(Y::from("$ref"), Y::from(name));
            Some(Y::Mapping(r))
        });
        if missing {
            continue;
        }
        let mut m = Mapping::new();
        m.insert(Y::from(e.verb.as_str()), arg);
        if e.names_new {
            let name = format!("h{next}");
            next += 1;
            m.insert(Y::from("as"), Y::from(name.as_str()));
            live.push(name);
        }
        steps.push(m);
        entries.push(*k);
    }
    // An `as:` name no later step reads.
    for i in 0..steps.len() {
        let Some(n) = steps[i].get("as").and_then(Y::as_str).map(str::to_owned) else { continue };
        if !steps[i + 1..].iter().any(|s| reads(&Y::Mapping(s.clone()), &n)) {
            steps[i].remove("as");
        }
    }
    let steps = steps
        .into_iter()
        .map(|m| match m.iter().next() {
            Some((k, Y::Null)) if m.len() == 1 => k.clone(),
            _ => Y::Mapping(m),
        })
        .collect();
    Drawn { steps, entries }
}

/// Whether `y` holds `{ $ref: name }`.
fn reads(y: &Y, name: &str) -> bool {
    match y {
        Y::Mapping(m) => m.get("$ref").and_then(Y::as_str) == Some(name) || m.values().any(|v| reads(v, name)),
        Y::Sequence(s) => s.iter().any(|v| reads(v, name)),
        _ => false,
    }
}
