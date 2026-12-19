//! The fluent check: `expect(&v)` and `s.expect(&v)`, one chain type,
//! whose every method is the twin of a YAML operator of the same name, on one engine.

use core::{cell::RefCell, fmt};

use cleantest_contract::{Matcher, Report, Sink};

use self::expectation::sealed::Sealed;
use crate::{
    FailureKind,
    value::{Canon, of},
};

/// What a scenario shares with the checks made through it: its failures and its names
/// (`as:`), which a `$ref` and `s.get` read.
#[derive(Default)]
pub(crate) struct Shared {
    pub(crate) failures: RefCell<Vec<(FailureKind, String)>>,
    pub(crate) names: RefCell<Vec<(String, Canon)>>,
    pub(crate) matchers: RefCell<Vec<&'static dyn Matcher>>,
}

/// A value a matcher compares with: any [`Report`] value, or a [`Ref`] read from the
/// scenario by `s.get(path)`, which the report names.
#[diagnostic::on_unimplemented(
    message = "`{Self}` is not a value cleantest can compare",
    label = "not `Report`",
    note = "a compared value's type reports itself: add `#[derive(Report)]` to `{Self}` (or `impl Report` by hand for a type you cannot derive on)"
)]
///
/// Sealed: the two impls (every `Report` type and `Ref`) are the whole set.
pub trait Operand: Sealed {
    /// Returns the operand's canonical value, and the path it was read from when it is a `Ref`.
    #[doc(hidden)]
    fn operand(&self) -> (Option<String>, Canon);
    /// Writes the operand as its own type reports it, for a comparison by the type's own
    /// `PartialOrd` (`Sink::ordered`).
    #[doc(hidden)]
    fn operand_report(&self, out: Sink<'_>);
}
impl<T: Report + ?Sized> Operand for T {
    fn operand(&self) -> (Option<String>, Canon) {
        (None, of(self))
    }
    fn operand_report(&self, out: Sink<'_>) {
        self.report(out);
    }
}

/// A value from the scenario's YAML, by path.
///
/// An `as:` name (`q1.bid`), a `types:` entry (`order.limit`) or a key (`sut.capacity`). An operand
/// of any matcher, named in the report: `fill.price: expected <= 12.15 (order.limit), got 12.2`.
/// Not itself a `Report` (that keeps "a value from the scenario" one meaning: an operand).
#[derive(Clone, Debug)]
pub struct Ref {
    pub(crate) name: String,
    pub(crate) v: Canon,
}
impl Operand for Ref {
    fn operand(&self) -> (Option<String>, Canon) {
        (Some(self.name.clone()), self.v.clone())
    }
    fn operand_report(&self, out: Sink<'_>) {
        self.v.report(out);
    }
}
impl fmt::Display for Ref {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({})", self.v, self.name)
    }
}

/// A part of a value, as `.at(path)` focuses on it (named only as `impl Report + Debug`).
#[derive(Clone, Debug)]
pub(crate) struct Node(pub(crate) Canon);
impl Report for Node {
    fn report(&self, out: Sink<'_>) {
        self.0.report(out);
    }
}

mod chain;
mod chain_methods;
mod expectation;
mod label;
pub use self::{
    chain::{Expect, expect},
    expectation::{Expectation, IntoExpectation},
};
pub(crate) use self::{
    chain_methods::chain_methods,
    label::{source_label, source_label_of},
};

pub mod m;
#[cfg(test)]
mod tests;
