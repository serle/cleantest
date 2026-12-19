//! The starting values and the expected ones are data;
//! the steps stay Rust.
use cleantest::prelude::*;
use programs::book::OrderBook;

#[test]
fn a_buy_meets_its_named_checks() {
    let s = Scenario::from_yaml(
        r"
        types:
          book: { asks: [[12.10, 2], [12.15, 1], [12.20, 4]] }
          limit: 12.15
        checks:
          fills: [{ price: 12.10, qty: 2, .. }, { price: 12.15, qty: 1, .. }]
          resting: [[12.20, 4]]
        ",
    );
    let mut book: OrderBook = s.build("book");
    let limit: f64 = s.build("limit");

    let fills = book.buy(3, limit);

    s.check("fills", &fills);
    s.check("resting", &book.asks);
    for fill in &fills {
        s.expect(&fill.price).le(s.get("limit"));
    }
    s.expect(&book.best_ask()).some(12.20);
}
