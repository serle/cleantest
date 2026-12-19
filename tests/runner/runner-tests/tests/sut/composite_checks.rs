//! A composite's checks: every part's declared invariants are checked by default, each named by
//! its part's path, and `invariants:` narrows them; a composite's `$satisfies` names its own
//! matcher list; and `invariants!` on a type-generic impl asks no `'static` bound.

use cleantest::prelude::*;
use cleantest_contract::{Detail, Invariants, invariants};
use serde::Deserialize;

/// A capped list.
#[derive(Debug, Deserialize, Report)]
pub struct Cap {
    #[serde(default)]
    items: Vec<u32>,
}
fn within_two(c: &Cap, _why: Detail<'_>) -> bool {
    c.items.len() <= 2
}
invariants!(Cap: within_two);
#[sut]
impl Cap {
    #[verb]
    pub fn push(&mut self, x: u32) {
        self.items.push(x);
    }
}
/// A counter.
#[derive(Debug, Deserialize, Report)]
pub struct Log {
    #[serde(default)]
    n: u32,
}
fn counted(l: &Log, why: Detail<'_>) -> bool {
    write!(why, "n = {}", l.n);
    l.n < 5
}
fn within_two_log(l: &Log, _why: Detail<'_>) -> bool {
    l.n <= 2
}
invariants!(Log: counted, within_two_log);
#[sut]
impl Log {
    #[verb]
    pub fn note(&mut self) {
        self.n += 1;
    }
}
/// A composite of a capped list and a counter.
#[sut]
#[derive(Debug)]
pub struct Pair {
    pub cap: Cap,
    pub log: Log,
}

/// Returns how `Pair`'s scenario `y` failed, or `<passed>`.
fn pair(y: &str) -> String {
    Pair::scenario(y).try_run().map_or_else(|f| f.to_string(), |()| "<passed>".into())
}

/// A composite checks every part's declared invariants by default, each named by its part's
/// path; an invariant that writes no detail prints no dangling ": ".
#[test]
fn a_composite_checks_its_parts_invariants_by_default() {
    let r = pair("steps:\n  - cap.push: 1\n  - cap.push: 2\n  - cap.push: 3\n  - log.note:\nexpect: { log: { n: 1 }, .. }\n");
    assert!(r.contains("at steps[2] `cap.push`: invariant cap.within_two broke\n"), "{r}");
    let alone = Cap::scenario("steps:\n  - push: 1\n  - push: 2\n  - push: 3\n").try_run().unwrap_err().to_string();
    assert!(alone.contains("at steps[2] `push`: invariant within_two broke\n"), "{alone}");
}

/// `invariants:` narrows by a part's path, or by the last segment when one invariant alone
/// ends with it; a name two invariants end with is a load error naming both.
#[test]
fn invariants_narrows_by_part_path_or_unique_name() {
    let steps = "steps:\n  - cap.push: 1\n  - cap.push: 2\n  - cap.push: 3\n  - log.note:\nexpect: { log: { n: 1 }, .. }\n";
    expect(&pair(&format!("invariants: [log.counted]\n{steps}"))).eq("<passed>");
    expect(&pair(&format!("invariants: [counted]\n{steps}"))).eq("<passed>");
    expect(&pair(&format!("invariants: [cap.within_two]\n{steps}"))).contains_substring("invariant cap.within_two broke");
    expect(&pair(&format!("invariants: none\n{steps}"))).eq("<passed>");
    expect(&pair(&format!("invariants: [within_two]\n{steps}"))).contains_substring("invariant cap.within_two broke");
    expect(&pair(&format!("invariants: [two]\n{steps}"))).contains_substring("invariants: `two` is not an invariant of this type; it has: cap.within_two, log.counted, log.within_two_log");
    let two = Twins::scenario("invariants: [within_two]\nsteps:\n  - a.push: 1\n").try_run().unwrap_err().to_string();
    expect(&two).contains_substring("invariants: `within_two` names `a.within_two` and `b.within_two`: write the one you mean");
}

/// A composite of two capped lists, whose invariants share their names.
#[sut]
#[derive(Debug)]
pub struct Twins {
    pub a: Cap,
    pub b: Cap,
}

/// A composite's `$satisfies` names a matcher the composite does not register: the
/// load error names the composite's own `#[sut(matchers = [..])]`.
#[test]
fn a_composites_unknown_matcher_names_its_own_list() {
    let r = pair("steps:\n  - log.note:\nexpect: { log: { n: { $satisfies: small } }, .. }\n");
    assert!(
        r.contains("$satisfies: no matcher named `small`, and `Pair` registers none: name the matcher's type in `#[sut(matchers = [..])]` on `Pair`, the scenario's type (a composite registers its own: its parts' are not merged)"),
        "{r}"
    );
}

/// A bag generic over its item.
#[derive(Debug, Deserialize, Report)]
pub struct Bag<T: Ord> {
    items: Vec<T>,
}
fn sorted<T: Ord>(b: &Bag<T>, _why: Detail<'_>) -> bool {
    b.items.is_sorted()
}
invariants!(impl<T: Ord> Bag<T>: sorted);

/// `invariants!` on a type-generic impl needs no `T: 'static` from its author.
#[test]
fn a_type_generic_invariants_table_needs_no_static_bound() {
    let t = <Bag<u32> as Invariants>::INVARIANTS;
    assert_eq!(t[0].0, "sorted");
    assert!((t[0].1)(&Bag { items: vec![1, 2] }, &mut String::new()));
    assert!(!(t[0].1)(&Bag { items: vec![2, 1] }, &mut String::new()));
}
