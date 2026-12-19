//! The gate the OS catalogue's rows compile through: this crate is a test build whole, so it
//! keeps its tokens. `cleantest-contract`'s own `__sim!` reads that crate's `sim` feature.

/// Keeps its tokens.
macro_rules! __sim {
    ($($t:tt)*) => { $($t)* };
}
pub(crate) use __sim;
