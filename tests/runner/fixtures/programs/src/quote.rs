//! An SPX quote row as a board stores it.
use cleantest_contract::PodFields;
use zerocopy::{Immutable, IntoBytes, KnownLayout, TryFromBytes};

/// Call or put.
#[repr(u8)]
#[derive(Clone, Copy, Debug, TryFromBytes, IntoBytes, KnownLayout, Immutable, PodFields)]
pub enum Right {
    /// A call.
    Call = 1,
    /// A put.
    Put = 2,
}

/// An SPX quote: 24 bytes, in the target's byte order (little-endian: `cleantest-contract` refuses big-endian targets).
#[repr(C)]
#[derive(Debug, TryFromBytes, IntoBytes, KnownLayout, Immutable, PodFields)]
pub struct QuoteRow {
    /// Strike, in index points.
    pub strike: u32,
    /// Call or put.
    pub right: Right,
    _pad: [u8; 3],
    /// Bid, in cents.
    pub bid_cents: u64,
    /// Ask, in cents.
    pub ask_cents: u64,
}
impl QuoteRow {
    /// Returns the mid, in cents, rounded down.
    #[must_use]
    pub fn mid_cents(&self) -> u64 {
        self.bid_cents.midpoint(self.ask_cents)
    }
}
