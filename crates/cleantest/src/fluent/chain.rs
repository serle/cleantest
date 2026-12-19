//! The chain: `expect(&v)`, its verdict, and the check at drop.

use core::{cmp::Ordering, fmt, mem, panic::Location};
use std::thread;

use cleantest_contract::{Event, Report, Sink};
#[cfg(feature = "googletest")]
use googletest::matcher::{Matcher, MatcherResult};

use crate::{
    Expectation, FailureKind, Operand,
    failure::{fail_test, render},
    fluent::{Node, Shared, chain_methods, source_label},
    kernel::require_kernel,
    ledger::note_check,
    m, value,
    value::{Canon, of},
};

pub(super) enum Held<'a, T: ?Sized> {
    Ref(&'a T),
    Own(Box<T>),
}

/// A fluent check of one value.
///
/// `expect(&quote.bid).gt(0).le(quote.ask)`. Every matcher in the chain is checked, and every
/// failing one reported, when the chain ends (its statement). Made by [`expect`] (failures fail the
/// test there) and by `s.expect` (failures join the scenario's one report, raised when the scenario
/// ends). A chain with no matcher fails.
///
/// The check runs when the chain is dropped, so a chain written as a statement is the whole
/// check: the matcher methods return `Self` without `#[must_use]`, and `expect` itself is
/// `#[must_use]` so a chain with no matcher is flagged.
pub struct Expect<'a, T: Report + ?Sized> {
    pub(super) actual: Held<'a, T>,
    pub(super) v: Canon,
    pub(super) at: &'static Location<'static>,
    pub(super) prefix: Option<String>,
    pub(super) lines: Vec<String>,
    pub(super) matchers: usize,
    pub(super) into: Option<&'a Shared>,
    pub(super) done: bool,
}

impl<T: Report + ?Sized> fmt::Debug for Expect<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Expect")
            .field("at", &self.at)
            .field("actual", &format_args!("{}", self.v))
            .field("matchers", &self.matchers)
            .finish_non_exhaustive()
    }
}

/// Starts a fluent check of one value: `expect(&quote.bid).le(quote.ask)`.
///
/// ```
/// use cleantest::prelude::*;
///
/// let strikes = vec![5000, 5050];
/// expect(&strikes).len(2).each(m::le(5100)).is_sorted();
/// ```
///
/// # Panics
///
/// When the kernel is older than Linux 7.0; and, at the end of the chain's statement, when a
/// matcher fails or the chain has none: the test fails with the report.
#[track_caller]
#[must_use = "a check needs a matcher: `expect(&x).is(..)`, `.eq(..)`, …"]
pub fn expect<T: Report + ?Sized>(actual: &T) -> Expect<'_, T> {
    Expect::new(Held::Ref(actual), Location::caller(), None)
}

impl<'a, T: Report + ?Sized> Expect<'a, T> {
    pub(super) fn new(actual: Held<'a, T>, at: &'static Location<'static>, into: Option<&'a Shared>) -> Self {
        require_kernel();
        let v = match &actual {
            Held::Ref(r) => of(*r),
            Held::Own(b) => of(&**b),
        };
        Self {
            actual,
            v,
            at,
            prefix: None,
            lines: vec![],
            matchers: 0,
            into,
            done: false,
        }
    }
    pub(crate) fn in_scenario(actual: &'a T, at: &'static Location<'static>, into: &'a Shared) -> Self {
        Self::new(Held::Ref(actual), at, Some(into))
    }
    pub(crate) fn in_scenario_owned(actual: Box<T>, at: &'static Location<'static>, into: &'a Shared) -> Self {
        Self::new(Held::Own(actual), at, Some(into))
    }
    pub(super) fn value(&self) -> &T {
        match &self.actual {
            Held::Ref(r) => r,
            Held::Own(b) => b,
        }
    }
    pub(super) fn path(&self) -> String {
        let base = source_label(self.at);
        match &self.prefix {
            None => base,
            Some(p) if p.starts_with('[') => format!("{base}{p}"),
            Some(p) => format!("{base}.{p}"),
        }
    }
    /// Checks `op` now; keep its lines for the end of the chain.
    pub(super) fn check(mut self, op: &Expectation) -> Self {
        note_check();
        self.matchers += 1;
        let names = self.into.map(|s| s.names.borrow().clone()).unwrap_or_default();
        let ms = self.into.map(|s| s.matchers.borrow().clone()).unwrap_or_default();
        let mut d = vec![];
        op.diff(&self.v, "", &names, &ms, &mut d);
        if !d.is_empty() {
            let p = self.path();
            self.lines.extend(d.into_iter().map(|l| match l.strip_prefix("<root>") {
                Some(rest) => format!("{p}{rest}"),
                None if l.starts_with('[') => format!("{p}{l}"),
                None => format!("{p}.{l}"),
            }));
        }
        self
    }
    /// `$eq` … `$ge` with a Rust operand. When the actual and the operand are values of one
    /// type that reports with `Sink::ordered`, the type's own `PartialOrd` decides (a version's
    /// `10.0 > 9.0`); otherwise the one engine does.
    pub(super) fn check_typed(mut self, op: &str, v: &(impl Operand + ?Sized)) -> Self {
        let Some(ord) = native_order(self.value(), v) else { return self.check(&Expectation::with(op, v)) };
        note_check();
        self.matchers += 1;
        let ok = ord.is_some_and(|o| match op {
            "$eq" => o.is_eq(),
            "$ne" => o.is_ne(),
            "$lt" => o.is_lt(),
            "$le" => o.is_le(),
            "$gt" => o.is_gt(),
            _ => o.is_ge(),
        });
        if !ok {
            let (_, w) = v.operand();
            let why = if ord.is_none() { " (its `PartialOrd` does not order them)" } else { "" };
            let line = format!("{}: expected {} {}, got {}{why}", self.path(), value::sym(op), value::show_v(&w), value::act(&self.v));
            self.lines.push(line);
        }
        self
    }

    chain_methods!();

    /// Focuses the chain on a part, by path (`"fills[2].price"`): the rest of the chain checks it.
    /// A missing part is a failure of its own.
    ///
    /// # Panics
    ///
    /// When `path` is not a path (`a.b[2]."quoted key"`).
    #[track_caller]
    pub fn at(mut self, path: &str) -> Expect<'a, impl Report + fmt::Debug + use<'a, T>> {
        let segs = value::parse_path(path).unwrap_or_else(|e| panic!(".at: {e}"));
        let sub = value::at(&self.v, &segs).cloned();
        let rel = value::render_path(&segs);
        let prefix = match &self.prefix {
            None => rel,
            Some(p) if rel.starts_with('[') => format!("{p}{rel}"),
            Some(p) => format!("{p}.{rel}"),
        };
        let mut lines = mem::take(&mut self.lines);
        self.done = true;
        let node = sub.unwrap_or_else(|| {
            let base = source_label(self.at);
            let sep = if prefix.starts_with('[') { "" } else { "." };
            lines.push(format!("{base}{sep}{prefix}: expected a value, got nothing (no such path in {})", self.v));
            Canon::Null
        });
        Expect {
            actual: Held::Own(Box::new(Node(node.clone()))),
            v: node,
            at: self.at,
            prefix: Some(prefix),
            lines,
            matchers: self.matchers,
            into: self.into,
            done: false,
        }
    }
}

/// The order of `actual` against `operand` by their type's own `PartialOrd`, when each reports
/// itself whole with `Sink::ordered` and they are one type: `Some(order)`; else `None`.
pub(super) fn native_order<A: Report + ?Sized, O: Operand + ?Sized>(actual: &A, operand: &O) -> Option<Option<Ordering>> {
    let mut out = None;
    let mut first = true;
    actual.report(Sink::new(&mut |e| {
        let was_first = mem::replace(&mut first, false);
        if let (true, Event::Ordered { value: a, cmp, type_name, .. }) = (was_first, e) {
            let mut first_b = true;
            operand.operand_report(Sink::new(&mut |e| {
                let was_first = mem::replace(&mut first_b, false);
                if let (true, Event::Ordered { value: b, type_name: tb, .. }) = (was_first, e)
                    && tb == type_name
                {
                    out = Some(cmp(a, b));
                }
            }));
        }
    }));
    out
}

#[cfg(feature = "googletest")]
impl<'a, T: Report + fmt::Debug + ?Sized> Expect<'a, T> {
    /// Checks the value against a googletest matcher (feature `googletest`).
    ///
    /// The matcher must match every borrow of the value (`eq`, `near`, `contains`,
    /// `matches_pattern!` over scalar fields). googletest's collection macros (`elements_are!`, `unordered_elements_are!`) match one
    /// borrow only and do not compile here: rustc says `one type is more general than the other`
    /// at the `.that(..)`. Use cleantest's twins: `.is("[3, 2]")` for `elements_are!`,
    /// `.unordered_elements_are([..])` for `unordered_elements_are!`, and
    /// `.is("[{ qty: 3, .. }, ..]")` for a nested pattern.
    /// Its explanation is quoted on the report's path line, and the failure joins the chain's
    /// (or the scenario's) report.
    pub fn that<M>(mut self, m: M) -> Self
    where
        M: for<'x> Matcher<&'x T>,
    {
        self.matchers += 1;
        let actual = self.value();
        if !Matcher::matches(&m, actual).is_match() {
            let want = Matcher::describe(&m, MatcherResult::Match).to_string();
            let why = Matcher::explain_match(&m, actual).to_string();
            let p = self.path();
            // googletest's description and explanation keep their own line breaks, indented
            // under the label, as every other check prints one difference per line.
            let indent = |s: &str| s.trim_end().lines().map(|l| format!("\n      {l}")).collect::<String>();
            let line = format!("{p}: expected (googletest):{}\n    got {}:{}", indent(&want), self.v, indent(&why));
            self.lines.push(line);
        }
        self
    }
}

/// The line of a chain with no matcher.
pub(super) const NO_MATCHER: &str = "`expect(..)` has no matcher, so it checks nothing: add one (`.is(..)`, `.eq(..)`, …)";

impl<T: Report + ?Sized> Drop for Expect<'_, T> {
    #[expect(clippy::print_stderr, reason = "the runner reports on the test's stderr, where libtest reports")]
    fn drop(&mut self) {
        if self.done {
            return;
        }
        if thread::panicking() {
            // A panic is already ending the test: raising these would abort it. Print them, so
            // a check that failed before the panic is not lost.
            if !self.lines.is_empty() {
                let mut s = format!(
                    "cleantest: {}:{}: the thread panicked before this check ended; its failures, not raised:\n",
                    self.at.file(),
                    self.at.line()
                );
                for l in &self.lines {
                    s.push_str(&value::lay_out(l, 2));
                    s.push('\n');
                }
                eprint!("{s}");
            }
            return;
        }
        if self.matchers == 0 {
            let p = self.path();
            self.lines.push(format!("{p}: {NO_MATCHER}"));
        }
        let lines = mem::take(&mut self.lines);
        // A name nothing registered is a naming error, not a value that differs.
        let kind = |l: &str| {
            if l.contains(value::UNKNOWN_MATCHER) {
                FailureKind::Load
            } else if l.ends_with(NO_MATCHER) {
                // Nothing was compared: the check checks nothing.
                FailureKind::Unchecked
            } else {
                FailureKind::Mismatch
            }
        };
        match self.into {
            Some(s) => s.failures.borrow_mut().extend(lines.into_iter().map(|l| (kind(&l), l))),
            None if !lines.is_empty() => {
                let f: Vec<_> = lines.into_iter().map(|l| (kind(&l), l)).collect();
                let src = format!("{}:{} (inline)", self.at.file(), self.at.line());
                fail_test(self.at, render(&src, &f));
            }
            None => {}
        }
    }
}
