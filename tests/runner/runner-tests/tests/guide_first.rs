//! A plain `#[test]` with fluent checks.
use cleantest::prelude::*;
use programs::book::OrderBook;

#[test]
fn a_buy_fills_the_best_sells_first() {
    let mut book = OrderBook::default();
    book.place_sell(12.20, 4);
    book.place_sell(12.10, 2);
    book.place_sell(12.15, 1);

    let fills = book.buy(3, 12.15);

    expect(&fills).len(2).each(m::is("{ price: { $le: 12.15 }, .. }"));
    expect(&book.best_ask()).some(12.20);
}
