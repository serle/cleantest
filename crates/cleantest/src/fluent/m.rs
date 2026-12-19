//! The matcher constructors, for the matchers that take a matcher.
//!
//! `.each(m::gt(0))`, `.some(m::ge(5000))`, `.any_of([m::lt(1), m::gt(9)])`. Each is the chain
//! method of the same name and the YAML operator `$name`. Not in the prelude: `eq`, `contains` and
//! `matches_regex` would shadow other names.

use cleantest_contract::{Matcher, Report, matcher_name};
use serde_yaml_ng::{Mapping, Value as Y};

use super::{Expectation, IntoExpectation, Operand};
use crate::fluent::expectation::matcher;

/// Matches a value that is equal to `v` (YAML `$eq`).
pub fn eq(v: impl Operand) -> Expectation {
    Expectation::with("$eq", &v)
}
/// Matches a value that is not equal to `v` (YAML `$ne`).
pub fn ne(v: impl Operand) -> Expectation {
    Expectation::with("$ne", &v)
}
/// Matches a value that is less than `v` (YAML `$lt`).
pub fn lt(v: impl Operand) -> Expectation {
    Expectation::with("$lt", &v)
}
/// Matches a value that is at most `v` (YAML `$le`).
pub fn le(v: impl Operand) -> Expectation {
    Expectation::with("$le", &v)
}
/// Matches a value that is greater than `v` (YAML `$gt`).
pub fn gt(v: impl Operand) -> Expectation {
    Expectation::with("$gt", &v)
}
/// Matches a value that is at least `v` (YAML `$ge`).
pub fn ge(v: impl Operand) -> Expectation {
    Expectation::with("$ge", &v)
}
/// Matches a value that is within `max_abs_error` of `v`, as googletest's `near` (YAML `$near: [v, max_abs_error]`).
pub fn near(v: impl Operand, max_abs_error: f64) -> Expectation {
    let mut o = Expectation::with("$near", &v);
    if let Y::Mapping(m) = &mut o.y
        && let Some(r) = m.get("$near").cloned()
    {
        m.insert(Y::from("$near"), Y::Sequence(vec![r, Y::from(max_abs_error)]));
    }
    o
}
/// Matches a value that is equal to one of `items` (YAML `$one_of`).
pub fn one_of<I: Report>(items: impl IntoIterator<Item = I>) -> Expectation {
    Expectation::list("$one_of", items)
}
/// Matches a value that is equal to none of `items` (YAML `$none_of`).
pub fn none_of<I: Report>(items: impl IntoIterator<Item = I>) -> Expectation {
    Expectation::list("$none_of", items)
}
/// Matches a value that is a string the regex `re` matches whole (anchored, as googletest's) (YAML `$matches_regex`).
pub fn matches_regex(re: &str) -> Expectation {
    Expectation::new("$matches_regex", Y::from(re))
}
/// Matches a value that is a string containing `s` (YAML `$contains_substring`).
pub fn contains_substring(s: &str) -> Expectation {
    Expectation::new("$contains_substring", Y::from(s))
}
/// Matches a value that is a string starting with `p` (YAML `$starts_with`).
pub fn starts_with(p: &str) -> Expectation {
    Expectation::new("$starts_with", Y::from(p))
}
/// Matches a value that is a string ending with `p` (YAML `$ends_with`).
pub fn ends_with(p: &str) -> Expectation {
    Expectation::new("$ends_with", Y::from(p))
}
/// Matches a value that has an item (or a map value) that `m` matches (YAML `$contains`).
pub fn contains(m: impl IntoExpectation) -> Expectation {
    Expectation::inner("$contains", m.into_expectation())
}
/// Matches a value that has every one of `items` among its items (YAML `$superset_of`).
pub fn superset_of<I: Report>(items: impl IntoIterator<Item = I>) -> Expectation {
    Expectation::list("$superset_of", items)
}
/// Matches a value that has only items that are among `items` (YAML `$subset_of`).
pub fn subset_of<I: Report>(items: impl IntoIterator<Item = I>) -> Expectation {
    Expectation::list("$subset_of", items)
}
/// Matches a value that has the items of `items`, in any order (YAML `$unordered_elements_are`).
pub fn unordered_elements_are<I: Report>(items: impl IntoIterator<Item = I>) -> Expectation {
    Expectation::list("$unordered_elements_are", items)
}
/// Matches a value that has a length `n` matches: a list's or a map's items, a string's bytes (as `str::len`), or bytes (YAML `$len`).
pub fn len(n: impl IntoExpectation) -> Expectation {
    Expectation::inner("$len", n.into_expectation())
}
/// Matches a value that is a string whose count of characters `n` matches, as googletest's `char_count` (YAML `$char_count`).
pub fn char_count(n: impl IntoExpectation) -> Expectation {
    Expectation::inner("$char_count", n.into_expectation())
}
/// Matches a value that is empty, as googletest's `is_empty` (YAML `$is_empty`).
pub fn is_empty() -> Expectation {
    Expectation::new("$is_empty", Y::Bool(true))
}
/// Matches a value that is sorted ascending, as std's `is_sorted` (YAML `$is_sorted`).
pub fn is_sorted() -> Expectation {
    Expectation::new("$is_sorted", Y::Bool(true))
}
/// Matches a value that has no item twice (YAML `$all_unique`).
pub fn all_unique() -> Expectation {
    Expectation::new("$all_unique", Y::Bool(true))
}
/// Matches a value that is bytes equal to the hex `h` (YAML `$hex`).
pub fn hex(h: &str) -> Expectation {
    Expectation::new("$hex", Y::from(h))
}
/// Matches a value that has the type `t`: null, bool, int, float, number, string, bytes, duration, slot, list or map (YAML `$type`).
pub fn has_type(t: &str) -> Expectation {
    Expectation::new("$type", Y::from(t))
}
/// Matches a value that is the enum variant whose reported name is `name` (YAML `$variant`).
pub fn variant(name: &str) -> Expectation {
    Expectation::new("$variant", Y::from(name))
}
/// Matches a value that is `Some`, and `m` matches the inside (`m::anything()` for any value) (YAML `$some`).
pub fn some(m: impl IntoExpectation) -> Expectation {
    Expectation::inner("$some", m.into_expectation())
}
/// Matches a value that is `None`, reported as null (YAML `null`).
pub fn none() -> Expectation {
    Expectation {
        y: Y::Null,
        names: vec![],
        matchers: vec![],
    }
}
/// Matches a value that is `Some` of any value (YAML `$some: { $anything: true }`).
pub fn is_some() -> Expectation {
    some(anything())
}
/// Matches a value that is `Ok` of any value (YAML `{ Ok: { $anything: true } }`).
pub fn is_ok() -> Expectation {
    ok(anything())
}
/// Matches a value that is `Err` of any value (YAML `{ Err: { $anything: true } }`).
pub fn is_err() -> Expectation {
    err(anything())
}
/// Matches a value that is `Ok`, and `m` matches the inside (YAML `{ Ok: m }`).
pub fn ok(m: impl IntoExpectation) -> Expectation {
    tagged("Ok", m.into_expectation())
}
/// Matches a value that is `Err`, and `m` matches the inside (YAML `{ Err: m }`).
pub fn err(m: impl IntoExpectation) -> Expectation {
    tagged("Err", m.into_expectation())
}
fn tagged(tag: &str, m: Expectation) -> Expectation {
    let mut map = Mapping::new();
    map.insert(Y::from(tag), m.y);
    Expectation {
        y: Y::Mapping(map),
        names: m.names,
        matchers: m.matchers,
    }
}
/// Matches a value that is NaN, as googletest's `is_nan` (YAML `$is_nan`).
pub fn is_nan() -> Expectation {
    Expectation::new("$is_nan", Y::Bool(true))
}
/// Matches a value that is finite, as googletest's `is_finite` (YAML `$is_finite`).
pub fn is_finite() -> Expectation {
    Expectation::new("$is_finite", Y::Bool(true))
}
/// Matches a value that may be anything: not checked, on purpose, as googletest's `anything` (YAML `$anything`).
pub fn anything() -> Expectation {
    Expectation::new("$anything", Y::Bool(true))
}
/// Matches a value that is a map without the key `key` (YAML `{ key: { $absent: true }, .. }`).
///
/// # Panics
///
/// When `key` does not make a YAML key.
pub fn absent(key: &str) -> Expectation {
    Expectation::yaml(&format!("{{ {key:?}: {{ $absent: true }}, .. }}"))
}
/// Returns the expectation a YAML literal writes; it may hold operators and `..`.
///
/// # Panics
///
/// When the YAML does not parse.
#[track_caller]
pub fn is(yaml: &str) -> Expectation {
    Expectation::yaml(yaml)
}
/// Matches a value that is not matched by `m` (YAML `$not`).
pub fn not(m: impl IntoExpectation) -> Expectation {
    Expectation::inner("$not", m.into_expectation())
}
/// Matches a value that is matched by at least one of `ms` (YAML `$any_of`).
pub fn any_of<const N: usize>(ms: [Expectation; N]) -> Expectation {
    Expectation::args("$any_of", ms.into())
}
/// Matches a value that is matched by every one of `ms` (YAML `$all_of`).
pub fn all_of<const N: usize>(ms: [Expectation; N]) -> Expectation {
    Expectation::args("$all_of", ms.into())
}
/// Matches a value that has every item (or map value) matched by `m`; each failing one is its own line (YAML `$each`).
pub fn each(m: impl IntoExpectation) -> Expectation {
    Expectation::inner("$each", m.into_expectation())
}
/// Matches a value that satisfies the custom matcher `m`, the same definition YAML names (YAML `$satisfies: name`).
pub fn satisfies(m: impl Matcher + 'static) -> Expectation {
    let m = matcher(m);
    let mut o = Expectation::new("$satisfies", Y::from(matcher_name(m)));
    o.matchers.push(m);
    o
}
/// Matches a value that satisfies the custom matcher `m` given `arg` (YAML `$satisfies: { name: arg }`).
pub fn satisfies_with(m: impl Matcher + 'static, arg: impl Report) -> Expectation {
    let m = matcher(m);
    // The argument is bound as a reported value, like every Rust operand.
    let bound = Expectation::with("$satisfies", &arg);
    let mut a = Mapping::new();
    a.insert(Y::from(matcher_name(m)), bound.y.get("$satisfies").cloned().unwrap_or(Y::Null));
    let mut o = Expectation::new("$satisfies", Y::Mapping(a));
    o.names = bound.names;
    o.matchers.push(m);
    o
}
