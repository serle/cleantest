//! The structural `Report` (no serde blanket) and the typed matchers.
use std::{collections::BTreeMap, time::Duration};

use cleantest::{Report, Size, expect, table};
use serde::Serialize;

#[derive(Report)]
struct Pair<T> {
    left: T,
    right: Option<T>,
}

#[derive(Report)]
enum Shape {
    Empty,
    One(u32),
    Two(u32, u32),
    Named { at: u32 },
}

/// A type that only derives Serialize opts in with `#[report(serde)]`.
#[derive(Serialize, Report)]
#[report(serde)]
struct Legacy {
    id: u32,
    tags: Vec<&'static str>,
}

#[test]
fn std_types_report_structurally() {
    expect(&(1u8, "a", 2.5f64)).is("[1, a, 2.5]");
    expect(&Some(vec![1, 2])).is("[1, 2]");
    expect(&None::<u32>).is("null");
    expect(&Ok::<u32, String>(3)).is("{ Ok: 3 }");
    expect(&BTreeMap::from([(1, "x"), (2, "y")])).is("{ 1: x, 2: y }");
    expect(&[[1, 2], [3, 4]]).is("[[1, 2], [3, 4]]");
    expect(&Duration::from_millis(250)).is("250ms");
}

#[test]
fn derived_report_is_structural_and_generic() {
    expect(&Pair { left: 1, right: None }).is("{ left: 1, right: null }");
    expect(&[Shape::Empty, Shape::One(1), Shape::Two(1, 2), Shape::Named { at: 3 }]).is("[Empty, { One: 1 }, { Two: [1, 2] }, { Named: { at: 3 } }]");
    expect(&Legacy { id: 7, tags: vec!["spx"] }).is("{ id: 7, tags: [spx] }");
}

#[test]
fn durations_and_sizes_compare_as_typed_values() {
    expect(&Duration::from_millis(40)).is("{ $lt: 100ms }");
    expect(&Duration::from_secs(150)).is("{ $gt: 2min, $lt: 3min }");
    expect(&Size(3 << 20)).is("{ $gt: 2m, $lt: 4m }");
}

#[test]
#[should_panic(expected = "Duration::from_millis(40): expected < 30ms, got 40ms")]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn a_duration_over_its_bound_fails() {
    expect(&Duration::from_millis(40)).is("{ $lt: 30ms }");
}

#[test]
#[should_panic(expected = "unknown operator `$lte`")]
fn an_unknown_operator_fails() {
    expect(&1u32).is("{ $lte: 3 }");
}

#[test]
#[should_panic(expected = "rows[0].build_error: expected a refusal containing invalid, got given 5 accepted as 5")]
fn a_row_that_builds_where_a_refusal_was_expected_shows_both() {
    table(|n: u32| n, "- { given: 5, build_error: invalid }");
}

#[test]
#[should_panic(expected = "filter_suppressed(): expected 2, got 3")]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn a_free_expect_names_what_the_test_compared() {
    let filter_suppressed = || 3u32;
    expect(&filter_suppressed()).is("2");
}

#[test]
fn a_function_of_two_arguments_takes_a_tuple() {
    // A call spread's strikes: the call bought at `strike`, the call sold `width` above it.
    let call_spread = |strike: u32, width: u32| [strike, strike + width];
    table(
        |(strike, width): (u32, u32)| call_spread(strike, width),
        r"
- { given: [5000, 50], expect: [5000, 5050] }
- { given: [5000, 5], expect: [5000, 5005] }
",
    );
}
