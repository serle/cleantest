//! A scenario with two wrong expectations, run to its report.
use cleantest::prelude::*;
use programs::book::OrderBook;

#[test]
fn a_report_names_every_difference_and_the_state() {
    let failure = OrderBook::scenario(
        r"
        sut: { asks: [[12.10, 2], [12.20, 4]] }
        steps:
          - buy: { qty: 3, limit: 12.20 }
            out: { $len: 1 }
          - buy: { qty: 1, limit: 12.20 }
            out: [{ price: 12.10, .. }]
        ",
    )
    .try_run()
    .unwrap_err();
    println!("{failure}");
    expect(&failure.to_string()).contains_substring("--- sut after steps[0]");
}
