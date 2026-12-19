//! A value whose type has no `Report` cannot be checked, and the error says what to do.
use cleantest::prelude::*;

struct Quote {
    bid: f64,
}

fn main() {
    let q = Quote { bid: 12.40 };
    expect(&q).is("{ bid: 12.40 }");
}
