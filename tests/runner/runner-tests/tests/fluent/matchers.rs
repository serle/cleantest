//! A custom matcher, registered per type (`#[sut(matchers = [..])]`, which writes
//! `Sut::MATCHERS`), named in YAML as `$satisfies`, and used in Rust as `.satisfies(M)`: one
//! definition for both sides.
use cleantest::prelude::*;
use programs::book::{Fill, OnTick, OrderBook, PriceTimeOrdered};

use crate::support::caught;

#[test]
fn yaml_names_a_registered_matcher() {
    OrderBook::scenario(
        r"
        sut: { asks: [[12.20, 3], [12.30, 5]] }
        steps:
          - buy: { qty: 4, limit: 12.30 }
            out: { $satisfies: price_time_ordered, $len: 2 }
        expect: { fills: { $satisfies: price_time_ordered, $each: { price: { $satisfies: { on_tick: 0.05 } }, .. } }, .. }
        ",
    )
    .run();
}

#[test]
fn rust_uses_the_same_definition() {
    let fills = vec![Fill { price: 12.20, qty: 3, seq: 1 }, Fill { price: 12.30, qty: 1, seq: 2 }];
    expect(&fills).satisfies(PriceTimeOrdered);
    expect(&fills[0].price).satisfies_with(OnTick, 0.05);
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn a_failing_matcher_reports_its_reason() {
    let f = OrderBook::scenario(
        r"
        sut: { asks: [[12.20, 3], [12.30, 5]] }
        steps:
          - sweep_backwards: 7
            out: { $satisfies: price_time_ordered }
        ",
    )
    .try_run()
    .err()
    .map(|f| f.to_string())
    .unwrap_or_default();
    assert!(f.contains("at steps[0] `sweep_backwards`: steps[0].out: expected to satisfy price_time_ordered ([0] at 12.3 (seq 1) comes before [1] at 12.2 (seq 2)), got:\n      - { price: 12.3, qty: 5, seq: 1 }\n      - { price: 12.2, qty: 2, seq: 2 }"), "{f}");
    let swept = vec![Fill { price: 12.30, qty: 1, seq: 1 }, Fill { price: 12.20, qty: 1, seq: 2 }];
    let msg = caught(|| {
        expect(&swept).satisfies(PriceTimeOrdered).len(2);
    });
    assert!(msg.contains("swept: expected to satisfy price_time_ordered ([0] at 12.3 (seq 1) comes before [1] at 12.2 (seq 2)), got:\n      - { price: 12.3, qty: 1, seq: 1 }\n      - { price: 12.2, qty: 1, seq: 2 }"), "{msg}");
    let msg = caught(|| {
        expect(&12.12).satisfies_with(OnTick, 0.05).is_finite();
    });
    assert!(msg.contains("12.12: expected to satisfy on_tick(0.05), got 12.12 (12.12 is 242.40 ticks of 0.05)"), "{msg}");
}

#[test]
fn an_unknown_name_is_a_load_error_listing_the_registered_ones() {
    let msg = caught(|| OrderBook::scenario("sut: {}\nexpect: { fills: { $satisfies: price_ordered }, .. }").run());
    assert!(msg.contains("failed: the scenario did not load"), "{msg}");
    assert!(
        msg.contains("$satisfies: no matcher named `price_ordered`; this type registers: [price_time_ordered, on_tick]"),
        "{msg}"
    );
}

#[test]
fn mode_2_registers_a_types_matchers_explicitly() {
    let s = Scenario::from_yaml("checks: { fills: { $satisfies: price_time_ordered } }").matchers_of::<OrderBook>();
    let fills = vec![Fill { price: 12.20, qty: 3, seq: 1 }];
    s.check("fills", &fills);
}
