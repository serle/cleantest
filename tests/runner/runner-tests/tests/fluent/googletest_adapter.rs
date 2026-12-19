//! The optional `googletest` feature adds `.that(m)` to the chain, free and inside a
//! scenario: typed partial matching (`matches_pattern!`) and googletest's long tail, its
//! failure joined to cleantest's report with googletest's explanation quoted.
use cleantest::prelude::*;
use googletest::prelude::*;
use programs::book::{Fill, QuoteRefused};

use crate::support::caught;

#[test]
fn matches_pattern_through_s_expect() {
    let s = Scenario::from_yaml("checks: { qty: 3 }");
    let fill = Fill { price: 12.20, qty: 3, seq: 1 };
    s.expect(&fill).that(matches_pattern!(Fill {
        price: near(12.2, 0.001),
        qty: eq(&3),
        ..
    }));
    s.check("qty", &fill.qty);
}

#[test]
#[cfg_attr(miri, ignore = "asserts the label read from the source; under Miri the label is `file:line:col`")]
fn a_failing_googletest_matcher_joins_the_report() {
    let msg = caught(|| {
        let s = Scenario::from_yaml("checks: {}");
        let refusal = QuoteRefused::Crossed { bid: 12.30, ask: 12.20 };
        s.expect(&refusal).that(matches_pattern!(QuoteRefused::Crossed { bid: lt(&12.25), .. }));
    });
    assert!(msg.contains("failed: a value differs from its expectation"), "{msg}");
    assert!(msg.contains("refusal: expected (googletest):\n      "), "{msg}");
    assert!(msg.contains("\n    got { Crossed: { bid: 12.3, ask: 12.2 } }:\n      which has field"), "{msg}");
}

/// `.that` takes googletest matchers over every borrow (`eq`, `near`, `contains`,
/// `matches_pattern!` over scalar fields); for a nested collection a test writes cleantest's
/// twins (`compile_fail/that_elements_are.rs` captures rustc's error for `elements_are!`).
#[test]
fn a_nested_collection_is_checked_with_cleantests_twins() {
    let v: Vec<u32> = vec![3, 2];
    expect(&v).that(contains(eq(&3)));
    expect(&v).eq([3, 2]);
    expect(&v).is("[3, 2]");
    expect(&v).unordered_elements_are([2, 3]);
    let fills = vec![Fill { price: 12.20, qty: 3, seq: 1 }, Fill { price: 12.10, qty: 1, seq: 2 }];
    expect(&fills).is("[{ qty: 3, .. }, { qty: 1, .. }]");
}
