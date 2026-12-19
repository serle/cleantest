//! `Report` for the standard types: structural, each generic over `T: Report`, with or without
//! serde. No blanket impl over `Serialize` exists.

#[cfg(feature = "alloc")]
mod alloc;
mod core;
#[cfg(feature = "std")]
mod std;
