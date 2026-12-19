//! The Vulkan conformance cases: what memory, images, semaphores, submissions and shared
//! descriptors must do, judged by the same code on a real GPU and on a simulated one.
//!
//! ```no_run
//! use cleantest_conformance::{Armed, RigError};
//! use cleantest_sim_vulkan::conformance::{Rig, Suite};
//! use worldports::ShareFds;
//!
//! fn judge(world: &impl Armed<World: ShareFds>) -> Result<(), RigError> {
//!     let rig = Rig::from_yaml("{ device: 0, name: NVIDIA RTX A1000, driver: 580.196.07 }")?;
//!     Suite::new(rig).run(world).assert_passed();
//!     Ok(())
//! }
//! # fn main() {}
//! ```
//!
//! [`Suite::run`] holds what one process can run after another. [`Suite::lend_memory`] and
//! [`Suite::borrow_memory`] are two processes' halves of one case.
//!
//! # What a real card has passed
//!
//! A case counts once a real card has passed it. Of the 38 cases, 37 have, and so have the two
//! halves: an RTX A1000 under driver 580.196.07, which was driving a display meanwhile.
//! `vk_device_lost` is owed there, since nothing loses that card's device without harm to what
//! else runs on it; a simulated card passes it.
//!
//! Every wait has a deadline on the world's clock, and no case shows a window.

mod bench;
mod cases;
mod rig;
mod simulated;
mod suite;
mod tables;

pub use rig::Rig;
pub use simulated::simulated;
pub use suite::{DEVICE_LOST, Suite};
