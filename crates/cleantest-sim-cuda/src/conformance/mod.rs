//! The CUDA conformance cases: what streams, words, events, memory, modules and kernels must do,
//! judged by the same code on a real GPU and on a simulated one.
//!
//! ```no_run
//! use cleantest_conformance::{Armed, RigError};
//! use cleantest_sim_cuda::conformance::{Rig, Suite};
//!
//! fn judge(world: &impl Armed) -> Result<(), RigError> {
//!     let rig = Rig::from_yaml("{ device: 0, name: NVIDIA RTX A1000, driver: 13000 }")?;
//!     Suite::new(rig).run(world).assert_passed();
//!     Ok(())
//! }
//! # fn main() {}
//! ```
//!
//! [`Suite::run`] holds what one process can run after another. A crashed kernel ends CUDA for
//! its process, so [`Suite::run_to_the_crash`] has one to itself; and
//! [`Suite::lend_memory`] and [`Suite::borrow_memory`] are two processes' halves of one case.
//!
//! # What a real card has passed
//!
//! A case counts once a real card has passed it. All 36 have: an RTX A1000 under driver
//! 580.196.07 (CUDA 13.0, the open kernel module), which was driving a display meanwhile.
//!
//! One answer is the kernel module's and no case's: under the open module that card reaches
//! ordinary host memory (`PAGEABLE_MEMORY_ACCESS` is 1), and the simulated one does not, as the
//! same card does not under the closed one. So a kernel given memory nobody registered crashes
//! in a test.
//!
//! Every wait has a deadline on the world's clock, and no kernel runs for more than some tens of
//! milliseconds.

mod bench;
mod cases;
mod kernels;
mod rig;
mod simulated;
mod suite;
mod tables;

pub use rig::Rig;
pub use simulated::simulated;
pub use suite::Suite;
