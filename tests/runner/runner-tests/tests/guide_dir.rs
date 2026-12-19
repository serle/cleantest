//! One test per file, `book::<file stem>`.
use cleantest::prelude::*;
use programs::book::OrderBook;

#[each_file("tests/scenarios/guide/book")]
fn book(s: Scenario<OrderBook>) {
    s.run();
}
