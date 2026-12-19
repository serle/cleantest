//! A downstream crate tests against `programs` through its public kit.
use programs::book::OrderBook;
use programs::testkit::{PriceTimeOrdered, Report, Scenario, book_with_ladder, each_file, expect};

/// The user's own type, deriving `Report` (the kit's, cleantest's): the derive names the traits
/// through this crate's `cleantest` line.
#[derive(Report)]
struct Sweep {
    qty: u32,
    limit: f64,
}

#[test]
fn the_kit_builds_a_book_and_its_matchers_check_it() {
    let mut book = book_with_ladder(12.20, 3, 0.05, 2);
    let order = Sweep { qty: 5, limit: 12.30 };
    let fills = book.buy(order.qty, order.limit);
    expect(&fills).len(3).satisfies(PriceTimeOrdered);
    expect(&order).is("{ qty: 5, .. }");
}

// A directory of scenario files; each subdirectory is a nested module.
#[each_file("tests/scenarios/sweeps")]
fn sweeps(s: Scenario<OrderBook>) {
    s.run();
}
