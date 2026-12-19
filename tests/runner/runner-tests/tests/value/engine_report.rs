//! The report's texts: tables, `..` as written, a
//! failure as a value, a free `$satisfies`, a panic mid-check.

use cleantest::{FailureKind, SutExt, expect, table};
use programs::book::{Fill, OrderBook};
use serde::Deserialize;

use crate::support::caught;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Leg {
    strike: u32,
    qty: i32,
}

#[test]
fn a_table_reports_each_row_that_differs() {
    let r = caught(|| {
        table(
            |l: Leg| i64::from(l.strike) * i64::from(l.qty),
            r"
            - given: { strike: 5000, qty: 2 }
              expect: 10000
            - given: { strike: 5000, qty: 2 }
              expect: 10001
            - given: { strike: 5000, qty: 1 }
              build_error: unknown field
            - given: { strike: 5000, qty: 1, side: buy }
              build_error: missing field
            - case: no expectation
              given: { strike: 5000, qty: 1 }
            - given: { strike: -1, qty: 1 }
              expect: 0
            ",
        );
    });
    let want = "table: 5 of 6 rows differ
failed: a value differs from its expectation (and 4 more)
  rows[1].expect: expected 10001, got 10000
  rows[2].build_error: expected a refusal containing unknown field, got given { strike: 5000, qty: 1 } accepted as 5000
  rows[3].build_error: expected a refusal containing missing field, got the refusal `unknown field `side`, expected `strike` or `qty``
  rows[4] (no expectation): has neither `expect:` nor `build_error:`
  rows[5].given: invalid value: integer `-1`, expected u32
";
    assert!(r.contains(want), "{r}");
    // A table whose first failure is an accepted refusal says so in its class line.
    let r = caught(|| table(|l: Leg| l.qty, "- given: { strike: 5000, qty: 1 }\n  build_error: too many"));
    assert!(r.contains("failed: a row expected to be refused was accepted\n"), "{r}");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn the_rest_marker_is_printed_as_written() {
    let fill = Fill { price: 12.15, qty: 2, seq: 1 };
    let r = caught(|| {
        expect(&fill).is("{ $one_of: [{ price: 1, .. }, { qty: 9, .. }] }");
    });
    assert!(r.contains("  fill: expected one of [{ price: 1, .. }, { qty: 9, .. }], got { price: 12.15, qty: 2, seq: 1 }\n"), "{r}");
}

#[test]
fn a_failure_is_a_value() {
    let f = OrderBook::scenario("sut: {}\nexpect: { bid: 1, .. }").try_run().unwrap_err();
    expect(&f.kind()).eq("Mismatch").is("Mismatch").eq(FailureKind::Mismatch);
    expect(&f).is("{ kind: Mismatch, report: { $contains_substring: 'expect.bid: expected 1, got 0.0' } }");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn a_free_satisfies_says_where_matchers_come_from() {
    let r = caught(|| {
        expect(&12.12).is("{ $satisfies: on_tick }");
    });
    assert!(r.contains("  12.12: $satisfies: no matcher named `on_tick`, and no matchers are registered here: outside a scenario, pass the matcher itself (`.satisfies(M)`, `.satisfies_with(M, arg)`, where `M` is your matcher's value); in a test that performs its steps in code, register a type's with `.matchers_of::<T>()`\n"), "{r}");
}

/// A chain alive when the test panics prints what it found (run with `--nocapture` to see it).
#[test]
#[should_panic(expected = "the test's own panic")]
fn a_check_alive_at_a_panic_prints_its_failures() {
    let bid = 12.1;
    let _held = expect(&bid).lt(5000).is_nan();
    panic!("the test's own panic");
}

/// The header counts rows: one row that differs in two places is one row that differs.
#[test]
fn a_row_differing_twice_counts_once() {
    let r = caught(|| {
        table(
            |l: Leg| (l.strike, l.qty),
            r"
            - given: { strike: 5000, qty: 2 }
              expect: [5000, 2]
            - given: { strike: 5000, qty: 2 }
              expect: [4950, 3]
            ",
        );
    });
    assert!(r.contains("table: 1 of 2 rows differ"), "{r}");
    assert!(r.contains("rows[1].expect[0]: expected 4950, got 5000") && r.contains("rows[1].expect[1]: expected 3, got 2"), "{r}");
}
