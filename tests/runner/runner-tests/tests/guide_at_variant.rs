//! A part of a value by path, and an enum's variant.
use cleantest::prelude::*;

#[derive(Report)]
struct Fill {
    price: f64,
    qty: u32,
}

#[derive(Report)]
enum Refused {
    Crossed { bid: f64, ask: f64 },
}

#[test]
fn the_second_fill_and_a_refusal() {
    let fills = vec![Fill { price: 12.15, qty: 2 }, Fill { price: 12.20, qty: 1 }];
    expect(&fills).at("[1].price").ge(12.20).le(12.25);
    let refusal = Refused::Crossed { bid: 12.30, ask: 12.20 };
    expect(&refusal).variant("Crossed");
    expect(&refusal).at("Crossed.bid").gt(12.20);
}
