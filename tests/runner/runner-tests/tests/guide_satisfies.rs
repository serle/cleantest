//! A custom matcher, registered by the type, used from YAML and Rust.
use cleantest::prelude::*;
use programs::book::{OnTick, PriceTimeOrdered};
use serde::Deserialize;

#[derive(Deserialize, Report)]
struct Fill {
    price: f64,
    qty: u32,
    seq: u32,
}

/// A tape of fills; its scenarios may name the two matchers.
#[derive(Deserialize, Report)]
struct Tape {
    fills: Vec<Fill>,
}

#[sut(matchers = [PriceTimeOrdered, OnTick])]
impl Tape {
    #[verb]
    pub fn print(&mut self, price: f64, qty: u32) {
        let seq = self.fills.len() as u32 + 1;
        self.fills.push(Fill { price, qty, seq });
    }
}

#[test]
fn fills_print_in_price_time_order_on_the_tick_grid() {
    Tape::scenario(
        r"
        sut: { fills: [] }
        steps:
          - print: { price: 2.85, qty: 2 }
          - print: { price: 2.90, qty: 1 }
        expect:
          fills: { $satisfies: price_time_ordered, $each: { price: { $satisfies: { on_tick: 0.05 } }, .. } }
        ",
    )
    .run();
}

#[test]
fn the_same_matchers_from_rust() {
    let mut tape = Tape { fills: vec![] };
    tape.print(2.85, 2);
    tape.print(2.90, 1);
    expect(&tape.fills).satisfies(PriceTimeOrdered);
    expect(&tape.fills[1].price).satisfies_with(OnTick, 0.05);
}
