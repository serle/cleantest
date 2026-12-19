//! The tests turn its library's
//! `testkit` feature on, and check it as any other.
use cleantest::prelude::*;
use programs::tape::Print;

#[test]
fn a_print_is_checked_through_its_test_only_report() {
    let print = Print {
        price: 12.15,
        qty: 2,
        stamp_ns: 1_733_000_000_000_000_000,
    };
    expect(&print).is("{ price: 12.15, qty: 2 }");
    expect(&print).at("qty").eq(2);
}
