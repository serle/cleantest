//! A `no_std`, allocator-free crate: its types report without serde or alloc.
//!
//! A fixture crate: the derives work under `#![no_std]` and under each feature alone, and both
//! exist only at crate level.
//!
//! Built with no features and with each of `cleantest-contract`' features alone (`cargo xtask hack`).

#![no_std]

use cleantest_contract::{PodFields, Report};
use zerocopy::{Immutable, IntoBytes, KnownLayout, TryFromBytes};

/// A fixed ring of SPX strikes.
#[derive(Debug, Report)]
pub struct Ring<const N: usize> {
    /// Each slot's strike, in index points; `None` until written.
    pub slots: [Option<u32>; N],
    /// The slot the next strike is written to, below `N`.
    pub head: usize,
}

/// A state, reported by name.
#[derive(Debug, Report)]
pub enum State {
    /// Nothing is held.
    Empty,
    /// Holds this many strikes.
    Holding(u32),
}

/// A wire header.
#[repr(C)]
#[derive(Debug, TryFromBytes, IntoBytes, KnownLayout, Immutable, PodFields)]
pub struct Header {
    /// The message's length in bytes, the header included.
    pub len: u32,
    /// The message's type code.
    pub kind: u16,
    _reserved: u16,
}
