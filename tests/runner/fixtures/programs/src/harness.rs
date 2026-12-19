//! The workspace's harness: the public kit, plus seams past the public API.

pub use crate::testkit::*;
use crate::watchlist::Watchlist;

/// Creates a watchlist holding these strikes, past the public constructor's checks (a seam).
#[must_use]
pub fn watchlist_holding(strikes: &[u32]) -> Watchlist {
    Watchlist::seeded(strikes.len(), strikes.to_vec())
}
