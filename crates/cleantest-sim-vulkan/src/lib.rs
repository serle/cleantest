//! A simulated GPU and `libvulkan.so.1`, the Vulkan driver that drives it.
//!
//! A test that uses the crate declares the GPU and the library in its world, and the program
//! under test binds and calls Vulkan as it does on a real card:
//!
//! ```yaml
//! world:
//!   host:
//!     devices:
//!       - gpu: { name: gpu0, driver: nvidia, uuid: GPU-7e0cbf16-3c7c-11f1-b0c4-0242ac120002 }
//!   libraries: { libvulkan.so.1: {} }
//!   faults: { gpu0.submit: { nth: 3, lost: true } }
//! ```
//!
//! ```text
//!  the program ──vkQueueSubmit2──► fake ──► the queue: waits, commands, barriers, signals
//!                                              │ after `queue`, then a piece every `copy`
//!                                              ▼
//!                                 one piece of one copy ──► the card's memory, or the host's
//!                                              │ all that came before a signal has landed
//!                                              ▼
//!  the program ◄── a semaphore's value, a fence, a sync file it polls
//! ```
//!
//! # What the card does
//!
//! It is an RTX A1000 as driver 580.196.07 drives it, and each answer was read from that card: its
//! memory types, its tiled images and where each of their bytes lies, and what a wrong import is
//! refused with. The cases that say the simulated card does what the real one does are in
//! `conformance` (the feature of that name).
//!
//! The copies between two barriers go on side by side, and each lands a piece at a time in an
//! order the run's seed picks. A reader that looks before the signal sees a picture half written.
//! Queues go on side by side too.
//!
//! Memory, semaphores and sync files are shared as on a real card: exported as descriptors, sent
//! over a socket, imported, by this library or by another that drives the GPU.
//!
//! What the valid-usage rules forbid fails the test, and the message names the rule, as the
//! validation layer does.
//!
//! # What is not there
//!
//! Shaders, and all that draws or computes: the commands are the fill, the copies and the
//! barrier. The extensions are the eight that `devlib-vulkan` knows. Of a barrier, its stages order the
//! commands, its layouts and its queue families are followed, and its access masks are not read:
//! a host read that lacks its barrier is not told. Nor is a use of an imported buffer that was
//! never acquired. Physical devices other than the card, such as a software renderer, are absent.

#![expect(non_snake_case, reason = "each fake keeps its parameters' C names")]

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest-sim-vulkan simulates a Linux library for a worldports world, which is Linux's");

mod chain;
#[cfg(feature = "conformance")]
pub mod conformance;
mod gpu;
mod layout;
mod library;
mod measured;
mod model;

pub use gpu::{Allocation, Gpu, Keys, Submission, Work};
pub use library::PROVIDERS;
