//! The atomics the shared blocks are made of: `core`'s, or loom's when the crate is built with
//! `--cfg loom`, so the loom models run the blocks' own read and write code.

#[cfg(not(loom))]
pub use core::sync::atomic::{AtomicU32, AtomicU64, fence};
#[cfg(loom)]
pub use loom::sync::atomic::{AtomicU32, AtomicU64, fence};
