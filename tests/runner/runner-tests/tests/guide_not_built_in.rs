//! What cleantest leaves to other tools. A condition decomposed into its operands is
//! assert2's `check!` (or std `assert!` with a message); a panic is `#[should_panic]`, or
//! `catch_unwind` when its message needs a matcher.
use std::panic;

use cleantest::prelude::*;

fn take(bid: f64, ask: f64) -> f64 {
    assert!(bid < ask, "crossed: bid {bid} >= ask {ask}");
    (bid + ask) / 2.0
}

#[test]
fn decomposed_conditions_and_panics() {
    let (bid, ask) = (12.10, 12.30);
    assert2::check!(ask - bid < 0.5);
    let mid = take(bid, ask);
    assert!(mid > bid, "mid {mid} not above bid {bid}");
    let panic = panic::catch_unwind(|| take(ask, bid)).unwrap_err();
    let message = panic.downcast_ref::<String>().cloned().unwrap_or_default();
    expect(&message).starts_with("crossed");
}

#[test]
#[should_panic(expected = "crossed: bid 12.3 >= ask 12.1")]
fn a_crossed_quote_panics() {
    take(12.30, 12.10);
}
