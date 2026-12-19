//! Hand a book the script built to code, or a
//! book code built to the script.
use cleantest::prelude::*;
use programs::book::OrderBook;

#[test]
fn the_script_hands_the_book_to_code() {
    let mut book = OrderBook::scenario(
        r"
        steps:
          - place_sell: { price: 12.10, qty: 2 }
          - place_sell: { price: 12.20, qty: 4 }
        ",
    )
    .run_into();
    let mut filled = 0;
    for _ in 0..6 {
        for fill in book.buy(1, 12.20) {
            filled += fill.qty;
        }
    }
    expect(&filled).eq(6);
    expect(&book.best_ask()).none();
}

#[test]
fn code_hands_a_book_to_the_script() {
    let mut book = OrderBook::default();
    for i in 0..5 {
        book.place_sell(12.20 + f64::from(i) * 0.05, 2);
    }
    OrderBook::scenario(
        r"
        steps:
          - buy: { qty: 3, limit: 12.25 }
            out: [{ price: 12.20, qty: 2, .. }, { price: 12.25, qty: 1, .. }]
        ",
    )
    .with_sut(book)
    .run();
}
