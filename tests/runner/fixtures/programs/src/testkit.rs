//! The public test kit: what a user of `programs` needs to test against it, written
//! against the public API (it names the crate as `::programs`, as a user would; the
//! testkit-surface lane holds it to that). Behind the non-default `testkit` feature; published
//! with the library.

// cleantest's whole prelude, so a user's test has one door for every name it writes (`Report`
// and its derive, `expect`, `m`, the trait that gives `OrderBook::scenario(..)`, …).
pub use ::cleantest::prelude::*;
use ::programs::book::OrderBook;
pub use ::programs::book::{OnTick, PriceTimeOrdered};

/// Returns an ask ladder: `levels` prices from `from`, one `tick` apart, `qty` contracts each.
#[must_use]
pub fn ask_ladder(from: f64, levels: u32, tick: f64, qty: u32) -> Vec<(f64, u32)> {
    (0..levels).map(|i| (from + f64::from(i) * tick, qty)).collect()
}

/// Creates a book resting an ask ladder.
#[must_use]
pub fn book_with_ladder(from: f64, levels: u32, tick: f64, qty: u32) -> OrderBook {
    OrderBook::with_asks(ask_ladder(from, levels, tick, qty))
}
