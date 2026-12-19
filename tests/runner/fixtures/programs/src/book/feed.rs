//! An SPX option quote feed: it publishes two-sided quotes, and refuses a crossed one.
use cleantest_contract::{Report, sut, verb};
use serde::Deserialize;
use thiserror::Error;

/// A two-sided quote.
#[derive(Clone, Copy, Debug, Deserialize, Report)]
pub struct Quote {
    /// The best bid.
    pub bid: f64,
    /// The best ask.
    pub ask: f64,
}

/// Why the feed refused a quote.
#[derive(Debug, Error, Report)]
#[non_exhaustive]
pub enum QuoteRefused {
    /// The bid is at or above the ask.
    #[error("the bid, {bid}, is at or above the ask, {ask}")]
    Crossed {
        /// The bid.
        bid: f64,
        /// The ask.
        ask: f64,
    },
}

/// A quote feed for one SPX option: it publishes two-sided quotes, numbered.
#[derive(Debug, Default, Deserialize, Report)]
pub struct Feed {
    /// Quotes published so far.
    #[serde(default)]
    pub published: u32,
}

#[sut]
impl Feed {
    /// Publishes a quote; its output is the quote, which a step may name with `as:`.
    ///
    /// # Errors
    ///
    /// [`QuoteRefused::Crossed`] when `bid >= ask`.
    #[verb]
    pub fn publish(&mut self, bid: f64, ask: f64) -> Result<Quote, QuoteRefused> {
        if bid >= ask {
            return Err(QuoteRefused::Crossed { bid, ask });
        }
        self.published += 1;
        Ok(Quote { bid, ask })
    }
}
