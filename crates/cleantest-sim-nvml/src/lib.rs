//! Simulated `libnvidia-ml.so.1` (NVML), NVIDIA's management library, as far as one question goes:
//! how much of a GPU's BAR1 there is and how much of it is free.
//!
//! BAR1 is the window of the card's PCI address space through which the processor, and other
//! devices, reach the card's memory. A test declares the GPU and the library, and the program under
//! test binds and calls NVML as it does on a real card:
//!
//! ```yaml
//! world:
//!   host:
//!     devices:
//!       - gpu: { name: gpu0, driver: nvidia, pci: "0000:41:00.0", bar1: 256MiB, others_bar1: 1048576 }
//!   libraries: { libnvidia-ml.so.1: {} }
//!   faults: { gpu0.nvml: { nth: 3, lost: true } }
//! ```
//!
//! | what the program asks | where the answer is |
//! |---|---|
//! | which GPUs there are | the world's `gpu:` entries whose `driver:` is `nvidia`, by their UUID |
//! | BAR1's size | the entry's `bar1:`, 8 GiB where it has none |
//! | what is free of it | the world's own account of the GPU: what a simulated library charges against its BAR1 counts |
//!
//! So where a test's program drives the GPU through another simulated library too, both find one
//! card: the UUID and the account are the world's, and neither crate knows the other.
//!
//! `others_bar1` is what the driver and other processes have mapped, in bytes. Without it, it is a
//! hundredth of the window: a real driver always has some mapped, so a program that takes the size
//! for what is free is wrong here too. It counts from the library's first start.
//!
//! # What is not there
//!
//! The rest of NVML: the driver library's crate binds these four functions and the version. A
//! function it lacks is refused when the program looks it up, as by a library that has none.

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest-sim-nvml simulates a Linux library for a worldports world, which is Linux's");

#[cfg(feature = "conformance")]
pub mod conformance;
mod gpu;
mod library;

pub use gpu::{Keys, Management, Nvml};
pub use library::PROVIDERS;
