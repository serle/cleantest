//! One argument grammar for both modes, a composite's parts default, and step
//! errors in the reader's words.
use cleantest::{Scenario, prelude::*};
use programs::book::{Desk, OrderBook};
use serde::Deserialize;

const STEPS: &str = r"
sut: {}
steps:
  - place_sell: [12.10, 2]
  - place_sell: { price: 12.20, qty: 4 }
  - buy: [1, 12.10]
    out: [{ price: 12.10, qty: 1, .. }]
expect: { asks: [[12.10, 1], [12.20, 4]], .. }
";

#[test]
fn the_same_file_runs_as_data_and_in_code() {
    OrderBook::scenario(STEPS).run();
    let s = Scenario::from_yaml(&STEPS.replace("expect:", "checks:\n  end:"));
    let mut book: OrderBook = s.sut();
    s.step("place_sell", |(price, qty): (f64, u32)| book.place_sell(price, qty));
    s.step("place_sell", |a: Sell| book.place_sell(a.price, a.qty));
    s.step("buy", |(qty, limit): (u32, f64)| book.buy(qty, limit));
    s.check("end", &book);
}

/// A verb's arguments by name, for the closure that reads the map.
#[derive(Deserialize)]
struct Sell {
    price: f64,
    qty: u32,
}

#[test]
fn a_list_of_the_wrong_length_names_the_parameters() {
    let f = OrderBook::scenario("sut: {}\nsteps:\n  - place_sell: [12.10]\n").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("at steps[0] `place_sell`: `place_sell` takes 2 arguments (price, qty), by name or as a list in that order; got a list of 1");
}

#[test]
fn a_wrong_argument_names_the_verb_not_the_step_type() {
    let f = OrderBook::scenario("sut: {}\nsteps:\n  - place_sell: 12.10\n").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("`place_sell`'s arguments (price, qty: a map of these names, or a list in this order)");
    expect(&f.contains("OrderBookStep")).eq(false);
    let f = OrderBook::scenario("sut: {}\nsteps:\n  - sell: [12.10, 2]\n").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("unknown step `sell`; OrderBook's steps: ");
}

#[test]
fn a_composite_part_left_out_takes_its_defaults() {
    Desk::scenario(
        r"
        steps:
          - feed.publish: { bid: 12.10, ask: 12.30 }
            out: { bid: 12.10, ask: 12.30 }
        expect: { feed: { published: 1 }, book: { bid: 0.0, .. } }
        ",
    )
    .run();
    Desk::scenario("sut: { feed: { published: 3 } }\nexpect: { feed: { published: 3 }, .. }").run();
}
