//! How a value reports itself, and what a system under test implements to be scripted.
//!
//! `no_std`, and no allocator unless the `alloc` feature is on. Every comparison goes through
//! [`Report`]: a value writes itself, as [`Event`]s, into a [`Sink`]. A library depends on
//! `cleantest-contract`, which re-exports every item here beside the derives and `#[sut]`; this
//! crate alone serves a `Report` written by hand.

#![no_std]

#[cfg(target_endian = "big")]
compile_error!("cleantest-report reads Pod integers as native little-endian; big-endian hosts are not supported");
#[cfg(all(feature = "std", not(target_os = "linux")))]
compile_error!("cleantest-report with `std` (the world's contract) builds on Linux only; without it, on any target");

#[cfg(feature = "alloc")]
extern crate alloc;
#[cfg(any(feature = "std", test))]
extern crate std;

#[cfg(feature = "alloc")]
pub mod duration;
mod give_back;
mod invariant;
#[cfg(feature = "alloc")]
mod matcher;
mod mode;
mod pod;
mod report;
mod scripted;
#[cfg(feature = "serde")]
mod serde_sink;
#[cfg(feature = "alloc")]
mod size;

/// What the macros' expansions name. Not public API.
#[cfg(feature = "alloc")]
#[doc(hidden)]
pub mod __private;

#[cfg(test)]
mod tests;

pub use give_back::GiveBack;
pub use invariant::{BrokenInvariant, Invariant, Invariants};
#[cfg(feature = "alloc")]
#[doc(hidden)]
pub use matcher::matcher_name;
#[cfg(feature = "alloc")]
pub use matcher::{Matcher, Tree};
pub use mode::{Awaited, Blocking, JoinMode, Mode};
pub use pod::{PodField, PodFields, PodLayout};
pub use report::{Bytes, Detail, Event, Explain, List, Map, Report, Sink};
pub use scripted::{Capability, Emission, Emit};
#[cfg(feature = "serde")]
pub use scripted::{Scripted, StepFuture, Sut};

/// Named at the root, so rustc's message for an `async fn` verb of a machine not marked
/// `awaited` names it there.
#[cfg(feature = "serde")]
#[doc(hidden)]
pub use __private::typestate::AwaitedMachine;
