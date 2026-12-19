//! `#[sut]` on `OrderBook`'s own impl and `#[verb]` on
//! each of its steps made them steps. A step's return value is its `out:`, and `- expect:` among
//! the steps checks the book at that point.
use cleantest::prelude::*;
use programs::book::OrderBook;

#[test]
fn a_buy_fills_the_best_sells_first() {
    OrderBook::scenario(
        r"
        steps:
          - place_sell: { price: 12.20, qty: 4 }
          - place_sell: { price: 12.10, qty: 2 }
          - expect: { asks: [[12.10, 2], [12.20, 4]], .. }
          - buy: { qty: 3, limit: 12.15 }
            out: [{ price: 12.10, qty: 2, seq: 1 }]
        expect: { asks: [[12.20, 4]], .. }
        ",
    )
    .run();
}
