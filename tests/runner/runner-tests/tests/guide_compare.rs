//! Comparisons, and `near` for floats.
use cleantest::prelude::*;

#[test]
fn a_quote_is_two_sided_and_near_its_mark() {
    let (bid, ask) = (12.10, 12.30);
    let mark = (bid + ask) / 2.0;
    expect(&bid).gt(0).lt(ask);
    expect(&ask).ge(bid).eq(12.30);
    expect(&mark).near(12.20, 0.001);
}
