//! An SPX quote feed and an order book: the parts of the multi-SUT `Desk`, and the
//! home of the book's custom matchers.
mod desk;
mod feed;
mod matchers;
mod order_book;

pub use desk::Desk;
pub use feed::{Feed, Quote, QuoteRefused};
pub use matchers::{OnTick, PriceTimeOrdered};
pub use order_book::{Fill, OrderBook};

// The names `#[sut]` writes exist in test builds only, so they are re-exported
// under the feature that brings `cleantest`, never unconditionally.
#[cfg(feature = "testkit")]
pub use desk::{DeskRefusal, DeskStep};
#[cfg(feature = "testkit")]
pub use feed::FeedStep;
#[cfg(feature = "testkit")]
pub use order_book::OrderBookStep;
