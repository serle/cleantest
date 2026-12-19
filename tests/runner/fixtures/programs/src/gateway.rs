//! An async order gateway in front of an SPX options venue: placing,
//! buying and cancelling are `async fn(&self)`s, each awaiting the venue's acknowledgement
//! after its `latency` on its world's clock, so several can be in flight at once. Clones share
//! one book, so a task can trade while the test watches. Production runs it on tokio
//! (`Gateway::new(latency)` is built in `Host<TokioClock>`, the production world on tokio's
//! clock); a test builds it in its scenario's world.
use core::{cell::RefCell, time::Duration};
use std::rc::Rc;

use cleantest_contract::{Report, Sink, sut, verb};
use serde::Deserialize;
use thiserror::Error;
use worldports::{Clock, World};
use worldports_host::{Host, TokioClock};

use crate::book::Fill;

/// A resting sell.
#[derive(Clone, Copy, Debug, Report)]
pub struct Ask {
    /// The gateway's id for it.
    pub id: u64,
    /// The price.
    pub price: f64,
    /// Contracts.
    pub qty: u32,
}

/// Why the venue refused.
#[derive(Clone, Copy, Debug, PartialEq, Error, Report)]
#[non_exhaustive]
pub enum Reject {
    /// No resting sell at or under the limit.
    #[error("nothing rests at or under the limit, {limit}")]
    NoLiquidity {
        /// The buy's limit.
        limit: f64,
    },
    /// No resting order has this id.
    #[error("no resting order has id {id}")]
    UnknownOrder {
        /// The id asked for.
        id: u64,
    },
}

#[derive(Debug, Default, Report)]
struct Book {
    asks: Vec<Ask>,
    fills: Vec<Fill>,
    #[report(skip)]
    next: u64,
}

/// A gateway's configuration: `sut:` in a scenario.
#[derive(Clone, Copy, Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GatewayConfig {
    /// The venue's round trip, on the world's clock, in the one duration grammar (`250ms`).
    /// Default 0: acknowledged at once.
    #[serde(default, with = "cleantest_contract::duration")]
    pub latency: Duration,
}

/// The gateway. Its report is the book: `asks` (best first) and `fills`.
#[derive(Debug, Clone)]
pub struct Gateway<W: World = Host<TokioClock>> {
    w: W,
    /// The venue's round trip, on the world's clock.
    pub latency: Duration,
    book: Rc<RefCell<Book>>,
}

impl<W: World> Report for Gateway<W> {
    fn report(&self, out: Sink<'_>) {
        self.book.borrow().report(out);
    }
}

impl Gateway {
    /// Creates a gateway on tokio's clock whose venue answers after `latency`. Call inside the runtime.
    /// The latency is all a production gateway configures, so `new` takes it bare; `in_world`
    /// takes `GatewayConfig`, the `sut:` a scenario reads.
    #[must_use]
    pub fn new(latency: Duration) -> Self {
        Self::in_world(Host::default(), GatewayConfig { latency })
    }
}

impl<W: World> Gateway<W> {
    /// Returns the world it runs in.
    #[must_use]
    pub fn world(&self) -> &W {
        &self.w
    }
    /// Returns the best (lowest) resting ask.
    #[must_use]
    pub fn best_ask(&self) -> Option<f64> {
        self.book.borrow().asks.first().map(|a| a.price)
    }
    /// Returns the fills so far.
    #[must_use]
    pub fn fills(&self) -> Vec<Fill> {
        self.book.borrow().fills.clone()
    }
    async fn venue(&self) {
        if !self.latency.is_zero() {
            let clock = self.w.clock();
            clock.sleep_by_async(clock.now() + self.latency).await;
        }
    }
}

// Its `Report` is written by hand, so `#[sut]` is told which field holds the world.
#[sut(world = w)]
impl<W: World> Gateway<W> {
    /// Creates a gateway in world `w` whose venue answers after `cfg.latency`.
    #[must_use]
    pub fn in_world(w: W, cfg: GatewayConfig) -> Self {
        Self {
            w,
            latency: cfg.latency,
            book: Rc::default(),
        }
    }
    /// Rests a sell and returns it once the venue acknowledges it.
    #[verb]
    pub async fn place_sell(&self, price: f64, qty: u32) -> Ask {
        self.venue().await;
        let mut b = self.book.borrow_mut();
        b.next += 1;
        let ask = Ask { id: b.next, price, qty };
        let at = b.asks.partition_point(|a| a.price <= price);
        b.asks.insert(at, ask);
        ask
    }
    /// Buys up to `qty` at `limit` or better and returns the fills, best price first.
    ///
    /// # Errors
    ///
    /// [`Reject::NoLiquidity`] when nothing rests at or under `limit`.
    #[verb]
    pub async fn buy(&self, qty: u32, limit: f64) -> Result<Vec<Fill>, Reject> {
        self.venue().await;
        let mut b = self.book.borrow_mut();
        let mut left = qty;
        let mut fills = vec![];
        while left > 0 && b.asks.first().is_some_and(|a| a.price <= limit) {
            let a = &mut b.asks[0];
            let take = left.min(a.qty);
            fills.push(Fill { price: a.price, qty: take, seq: a.id });
            a.qty -= take;
            left -= take;
            if a.qty == 0 {
                b.asks.remove(0);
            }
        }
        if fills.is_empty() {
            return Err(Reject::NoLiquidity { limit });
        }
        b.fills.extend(fills.iter().copied());
        Ok(fills)
    }
    /// Cancels a resting sell.
    ///
    /// # Errors
    ///
    /// [`Reject::UnknownOrder`] when no resting sell has `id`.
    #[verb]
    pub async fn cancel(&self, id: u64) -> Result<(), Reject> {
        self.venue().await;
        let mut b = self.book.borrow_mut();
        let before = b.asks.len();
        b.asks.retain(|a| a.id != id);
        if b.asks.len() == before { Err(Reject::UnknownOrder { id }) } else { Ok(()) }
    }
    /// Clears the fills: a sync verb, which awaits nothing, mixed with the async ones.
    #[verb]
    pub fn clear_fills(&mut self) {
        self.book.borrow_mut().fills.clear();
    }
}
