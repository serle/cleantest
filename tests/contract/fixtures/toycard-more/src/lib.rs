//! A second library over the toy card, `libtoymore.so.1`, written outside the card's crate: as a
//! vendor's library adds calls to devices another library opened.
//!
//! A fixture crate: extending a card's crate from another is what it shows.

mod lamps;
mod more;
mod pair;

pub use lamps::{BLOWN, Lamps, LampsKeys};
pub use more::{Count, PROVIDERS, toy_more_count};
pub use pair::{Half, Left, LeftPoint, Right, RightPoint, SameKey, SamePoint, Side};
