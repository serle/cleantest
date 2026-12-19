//! A googletest matcher over a borrowed value through `.that` (feature
//! `googletest`).
use cleantest::prelude::*;
use googletest::prelude::*;

#[derive(Debug, Report)]
struct Fill {
    price: f64,
    qty: u32,
}

#[test]
fn a_fill_matches_a_typed_pattern() {
    let fill = Fill { price: 12.20, qty: 3 };
    expect(&fill).that(matches_pattern!(Fill {
        price: near(12.2, 0.001),
        qty: eq(&3),
        ..
    }));
}
