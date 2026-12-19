//! A matcher value, `Expectation`, and what a matcher argument may be (`IntoExpectation`).

use core::{cell::Cell, fmt};

use cleantest_contract::{Matcher, Report};
use serde_yaml_ng::{Mapping, Value as Y};

use crate::{
    Operand,
    fluent::Ref,
    value::{Canon, Ctx, compare, of, yaml_text},
};

/// A matcher.
///
/// One YAML operator map (`{ $lt: 5 }`), so a Rust method and its YAML key are one thing on one
/// engine. Built by the [`m`](crate::m) constructors, for the matchers that take a matcher (`each`, `not`,
/// `any_of`, `all_of`, `some`, `ok`, `err`).
#[derive(Clone)]
pub struct Expectation {
    pub(super) y: Y,
    pub(super) names: Vec<(String, Canon)>,
    pub(super) matchers: Vec<&'static dyn Matcher>,
}

/// A matcher value as the registry holds it. A matcher is a unit struct (`PriceTimeOrdered`),
/// whose box allocates nothing; one with fields lives for the rest of the test process.
pub(super) fn matcher(m: impl Matcher + 'static) -> &'static dyn Matcher {
    Box::leak(Box::new(m))
}

impl fmt::Debug for Expectation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Expectation")
            .field("yaml", &yaml_text(&self.y))
            .field("names", &self.names.iter().map(|(n, _)| n).collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Expectation {
    pub(super) fn new(op: &str, arg: Y) -> Self {
        let mut m = Mapping::new();
        m.insert(Y::from(op), arg);
        Self {
            y: Y::Mapping(m),
            names: vec![],
            matchers: vec![],
        }
    }
    /// `{ op: operand }`: the operand is held as a reported value (its exact type kept), bound
    /// under a name its `$ref` reads; a [`Ref`] keeps its own name for the report.
    pub(crate) fn with(op: &str, o: &(impl Operand + ?Sized)) -> Self {
        let (name, v) = o.operand();
        let key = name.unwrap_or_else(|| format!("__operand{}", NEXT.with(|n| n.replace(n.get() + 1))));
        let mut r = Mapping::new();
        // One quoted segment, so a dotted name (`order.limit`) is one binding, not a path.
        r.insert(Y::from("$ref"), Y::from(format!("\"{key}\"")));
        let mut s = Self::new(op, Y::Mapping(r));
        s.names.push((key, v));
        s
    }
    /// A plain value where a matcher is taken: equality, written as YAML writes a plain value
    /// (`{ Ok: 8 }`, `$len: 3`), so the report line is its YAML twin's.
    pub(super) fn value(o: &(impl Operand + ?Sized)) -> Self {
        let mut s = Self::with("$ref", o);
        if let Y::Mapping(m) = &s.y
            && let Some(r) = m.get("$ref").and_then(|r| r.get("$ref")).cloned()
        {
            let mut plain = Mapping::new();
            plain.insert(Y::from("$ref"), r);
            s.y = Y::Mapping(plain);
        }
        s
    }
    pub(super) fn args(op: &str, args: Vec<Expectation>) -> Self {
        let names = args.iter().flat_map(|a| a.names.clone()).collect();
        let matchers = args.iter().flat_map(|a| a.matchers.clone()).collect();
        let mut s = Self::new(op, Y::Sequence(args.into_iter().map(|a| a.y).collect()));
        s.names = names;
        s.matchers = matchers;
        s
    }
    pub(super) fn inner(op: &str, inner: Expectation) -> Self {
        let mut s = Self::new(op, inner.y);
        s.names = inner.names;
        s.matchers = inner.matchers;
        s
    }
    /// `{ op: [items] }`: each item held as a reported value (its exact type kept, never
    /// written out as YAML text), bound under a name its `$ref` reads.
    pub(super) fn list<I: Report>(op: &str, items: impl IntoIterator<Item = I>) -> Self {
        let (refs, names): (Vec<Y>, Vec<(String, Canon)>) = items
            .into_iter()
            .map(|i| {
                let key = format!("__operand{}", NEXT.with(|n| n.replace(n.get() + 1)));
                let mut r = Mapping::new();
                r.insert(Y::from("$ref"), Y::from(format!("\"{key}\"")));
                (Y::Mapping(r), (key, of(&i)))
            })
            .unzip();
        let mut s = Self::new(op, Y::Sequence(refs));
        s.names = names;
        s
    }
    #[track_caller]
    pub(crate) fn yaml(text: &str) -> Self {
        let y = serde_yaml_ng::from_str(text).unwrap_or_else(|e| panic!("`.is({text:?})`: the YAML does not parse: {e}"));
        Self { y, names: vec![], matchers: vec![] }
    }
    pub(crate) fn diff(&self, actual: &Canon, path: &str, names: &[(String, Canon)], matchers: &[&'static dyn Matcher], out: &mut Vec<String>) {
        let mut all = names.to_vec();
        all.extend(self.names.iter().cloned());
        let mut ms = matchers.to_vec();
        ms.extend(self.matchers.iter().copied());
        compare(
            path,
            &self.y,
            actual,
            &Ctx {
                names: &all,
                root: None,
                matchers: &ms,
            },
            out,
        );
    }
}

thread_local! {
    static NEXT: Cell<u32> = const { Cell::new(0) };
}

/// A plain value where a matcher is taken is equality.
///
/// `.len(3)`, `.each(0)`, `m::some(5000)`. A matcher argument: a matcher ([`m`](crate::m)'s constructors), or
/// a plain value, which is the equality matcher (`.some(12.20)` is `.some(m::eq(12.20))`): any
/// [`Report`] value, struct and enum values included, or a [`Ref`].
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a matcher argument",
    label = "neither a matcher nor a `Report` value",
    note = "a matcher argument is a matcher (`m::lt(5)`, `m::some(..)`) or a plain value, compared by equality; a value's type reports itself: add `#[derive(Report)]` to `{Self}`"
)]
pub trait IntoExpectation: sealed::Sealed {
    /// Converts the argument into the matcher it stands for: a value compares by equality.
    fn into_expectation(self) -> Expectation;
}
/// `IntoExpectation` is closed: a matcher argument is a `Report` value, a matcher or a `Ref`.
pub(super) mod sealed {
    use cleantest_contract::Report;

    use super::{Expectation, Ref};

    pub trait Sealed {}
    impl<T: Report + ?Sized> Sealed for T {}
    impl Sealed for Expectation {}
    impl Sealed for Ref {}
}
impl<T: Report> IntoExpectation for T {
    fn into_expectation(self) -> Expectation {
        Expectation::value(&self)
    }
}
impl IntoExpectation for Expectation {
    fn into_expectation(self) -> Expectation {
        self
    }
}
impl IntoExpectation for Ref {
    fn into_expectation(self) -> Expectation {
        Expectation::value(&self)
    }
}
