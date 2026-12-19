//! A simulated GPU and `libcuda.so.1`, the driver library that drives it.
//!
//! A test that uses the crate declares the GPU and the library in its world, gives each kernel a
//! [`Twin`], and the program under test binds and calls CUDA as it does on a real card:
//!
//! ```yaml
//! world:
//!   host:
//!     devices:
//!       - gpu: { name: gpu0, driver: nvidia, uuid: GPU-7e0cbf16-3c7c-11f1-b0c4-0242ac120002 }
//!   libraries: { libcuda.so.1: {} }
//!   faults: { gpu0.kernel: { nth: 3, crash: true } }
//! ```
//!
//! ```text
//!  the program ──cuLaunchKernel──► fake ──► the stream's queue
//!                                              │ after `kernel`, in order
//!                                              ▼
//!                                         the kernel's twin ──► the card's memory, or the host's
//!                                              │
//!                                              ▼
//!  the program ◄── a word it polls, an event, a wait, or a function of its own that the
//!                  library's thread `cuda-callbacks` calls
//! ```
//!
//! # What the card does
//!
//! It is an RTX A1000 as driver 580.196.07 drives it, and each answer was read from that card: what a
//! wrong argument is refused with, which calls wait and for what, how many entries a stream
//! holds, and what is left once a kernel has crashed. Two streams go on side by side in an order
//! the run's seed picks. The cases that say the simulated card does what the real one does are
//! in `conformance` (the feature of that name).
//!
//! A kernel's twin does what the kernel does, at the instant the stream reaches it. One made with
//! [`Twin::in_steps`] writes a part at a time, so a copy on another stream, the host, a network
//! card or another process sees the parts that have landed and no more.
//!
//! An allocation made with `cuMemCreate` is shared between processes as on a real card: exported
//! as a descriptor, sent over a socket, imported, and written by either.
//!
//! What another library exported comes in with `cuImportExternalMemory` and
//! `cuImportExternalSemaphore`, as Vulkan's memory and semaphores do: the same bytes, and the
//! same counter. The real driver takes a wrong length, and a semaphore for memory, and says
//! nothing; here either fails the test.
//!
//! # What is not there
//!
//! Compiling or running PTX; the card's speed, its caches and the order of two kernels' stores.
//! Managed memory, library loading (`cuLibraryLoadData`), graphs and stream capture, shares of the
//! processors and cooperative launches are absent, and a table that asks for one is told so, as by
//! a driver that lacks it.
//! A write that a stream has not yet made visible: another library sees it at once.

#![expect(non_snake_case, reason = "each fake keeps its parameters' C names")]

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest-sim-cuda simulates a Linux library for a worldports world, which is Linux's");

#[cfg(feature = "conformance")]
pub mod conformance;
mod gpu;
mod library;
mod model;
mod module;
mod twin;

pub use gpu::{Callback, Gpu, Keys, Launch, Work};
pub use library::PROVIDERS;
pub use twin::{Kernel, Step, Twin};
