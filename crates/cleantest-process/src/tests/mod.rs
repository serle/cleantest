//! Unit tests of the crate's pieces.

#[cfg(not(loom))]
mod blocks;
#[cfg(loom)]
mod loom;
#[cfg(not(loom))]
mod ring;
// Each case starts a process and arms a filter in it, which Miri has no kernel for.
#[cfg(all(not(loom), not(miri), target_arch = "x86_64"))]
mod run;
