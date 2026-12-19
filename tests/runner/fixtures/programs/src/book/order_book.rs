//! An order book: top of book, resting asks, and the fills a buy makes.
use cleantest_contract::{Report, sut, verb};
use serde::Deserialize;

use super::{OnTick, PriceTimeOrdered, Quote};

/// One fill of a buy.
#[derive(Clone, Copy, Debug, Deserialize, Report)]
pub struct Fill {
    /// The price.
    pub price: f64,
    /// Contracts filled.
    pub qty: u32,
    /// The book's sequence number when it filled (time priority).
    pub seq: u64,
}

/// An order book's top of book and the fills it has made.
#[derive(Debug, Default, Deserialize, Report)]
#[serde(default)]
pub struct OrderBook {
    /// The best bid.
    pub bid: f64,
    /// The best ask.
    pub ask: f64,
    /// Ask levels, `(price, qty)`, best first.
    pub asks: Vec<(f64, u32)>,
    /// The fills so far, in the order they happened.
    pub fills: Vec<Fill>,
    seq: u64,
}

impl OrderBook {
    /// Creates a book resting these asks, best first.
    #[must_use]
    pub fn with_asks(asks: Vec<(f64, u32)>) -> Self {
        Self { asks, ..Self::default() }
    }
    /// Returns the best (lowest) resting ask, if any.
    #[must_use]
    pub fn best_ask(&self) -> Option<f64> {
        self.asks.first().map(|&(price, _)| price)
    }
}

#[sut(matchers = [PriceTimeOrdered, OnTick])]
impl OrderBook {
    /// Rests a sell of `qty` contracts at `price`: behind every sell at a price as good or better.
    #[verb]
    pub fn place_sell(&mut self, price: f64, qty: u32) {
        let at = self.asks.partition_point(|&(p, _)| p <= price);
        self.asks.insert(at, (price, qty));
    }
    /// Takes a quote as the new top of book.
    #[verb]
    pub fn take(&mut self, quote: Quote) {
        self.bid = quote.bid;
        self.ask = quote.ask;
    }
    /// Buys up to `qty` contracts at `limit` or better and returns the fills, best price first.
    #[verb]
    pub fn buy(&mut self, qty: u32, limit: f64) -> Vec<Fill> {
        let mut left = qty;
        let mut out = vec![];
        for (price, avail) in &mut self.asks {
            if left == 0 || *price > limit {
                break;
            }
            let n = left.min(*avail);
            *avail -= n;
            left -= n;
            self.seq += 1;
            out.push(Fill { price: *price, qty: n, seq: self.seq });
        }
        self.asks.retain(|(_, q)| *q > 0);
        self.fills.extend(out.iter().copied());
        out
    }
    /// Buys with a planted bug: it walks the ask levels from the worst (for the failing
    /// report of the custom matcher).
    #[verb]
    pub fn sweep_backwards(&mut self, qty: u32) -> Vec<Fill> {
        self.asks.reverse();
        let f = self.buy(qty, f64::MAX);
        self.asks.reverse();
        f
    }
}
