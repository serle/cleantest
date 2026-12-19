//! A desk: a feed and a book, driven together as one multi-SUT.
use cleantest_contract::sut;

use super::{Feed, OrderBook};

/// A trading desk: a feed and a book, driven together. Steps are `feed.publish`
/// and `book.take`; its report is `{ feed: …, book: … }`.
#[sut]
#[derive(Debug)]
pub struct Desk {
    /// The quote feed.
    pub feed: Feed,
    /// The order book.
    pub book: OrderBook,
}
