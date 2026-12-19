//! A YAML literal, exact without `..`, partial with it.
use cleantest::prelude::*;

#[derive(Report)]
struct Fill {
    price: f64,
    qty: u32,
    venue: &'static str,
}

#[test]
fn a_fill_is_matched_on_the_fields_that_matter() {
    let fills = [Fill { price: 12.15, qty: 2, venue: "CBOE" }, Fill { price: 12.20, qty: 1, venue: "CBOE" }];
    expect(&fills[0]).is("{ price: 12.15, qty: 2, venue: CBOE }");
    expect(&fills[0]).is("{ qty: { $ge: 1 }, .. }");
    expect(&fills).is("[{ price: 12.15, .. }, ..]");
}
