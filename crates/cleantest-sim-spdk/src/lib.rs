//! Simulated NVMe drives and targets and the SPDK that drives them: `libspdk_env_dpdk.so.16.1`
//! and the files beside it.
//!
//! SPDK runs on DPDK's environment, which [`cleantest_sim_dpdk`] simulates: the two share one
//! environment and one map of memory for devices, as the real ones do. One file in a world's
//! `libraries:` brings in the rest of its set; a program that starts DPDK itself names DPDK's too:
//!
//! ```yaml
//! world:
//!   libraries:
//!     libspdk_env_dpdk.so.16.1: {}
//!     librte_ethdev.so.26: {}
//! ```
//!
//! SPDK's start loads files of DPDK's, so a program that uses both binds DPDK before it: bound
//! only afterwards, DPDK is refused, as on the real libraries.
//!
//! A drive is a device of the machine, `nvme`: on the bus, or with a `target` behind an address
//! of NVMe over TCP. [`Keys`] are what a scenario may say of it, and [`Io`] what it may arm:
//!
//! ```yaml
//! world:
//!   host:
//!     devices:
//!       - nvme: { name: nvme0, pci: 0000:41:00.0, blocks: 65536 }
//!       - nvme: { name: far0, target: { address: 127.0.0.1, port: 4420, nqn: nqn.2016-06.io.spdk:one } }
//!   faults:
//!     nvme0.io: { nth: 3, lose: true }
//! ```
//!
//! # What is there
//!
//! - **The env layer:** its one start, by itself or over the program's own environment; memory for
//!   devices; the program's memory registered for them; addresses and transport ids read.
//! - **Controllers:** found, attached once or again, detached, and what they say of themselves.
//! - **Queue pairs:** as many requests and entries as the real driver holds, ends told only in a
//!   poll and in the order the drive answers, timeouts, and what a free does to what is out.
//! - **Resets,** the failure of a drive or a target, pairs connected again, and the two admin
//!   commands by which a program deletes a pair's queues itself.
//! - **Reads, writes and flushes,** cut into the parts a drive takes. A drive on the bus reaches
//!   only memory it was given; over TCP the program's thread copies.
//! - **Memory domains** of a command's, and one map of memory for devices with DPDK, from which each
//!   library takes what the other mapped.
//! - **Threads, subsystems and block devices:** messages and channels, a JSON configuration, bdevs
//!   of memory, of nothing and of a drive, requests that are cut or wait for a free one, and the
//!   removal of a bdev while it is open.
//!
//! # What is not there
//!
//! - Physical addresses for devices (`iova_mode` `pa`, a host with no IOMMU), and memory shared
//!   with other processes.
//! - Queues in memory of the program's, pairs that connect by themselves (`async_mode`), and a
//!   program attached to a discovery subsystem itself.
//! - Admin commands other than the two deletes: each is answered as one the drive does not know,
//!   and fails the test. The admin queue has room for any number.
//! - A completion's `cdw0`, `cdw1` and `sqhd`, which are 0.
//! - RDMA, drives that lend the program memory of their own, and blocks with metadata.
//! - A bdev of a drive whose queue pair fails: how it resets and connects again. The test fails.
//! - Other methods of a configuration, other parameters of those there are, and comments in its
//!   text. Each fails the test.

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest-sim-spdk simulates a Linux library for a worldports world, which is Linux's");

#[cfg(feature = "conformance")]
pub mod conformance;
mod drive;
#[cfg(feature = "conformance")]
mod exports;
mod library;

pub use drive::{AdminFault, Io, Keys, NvmeDrive, Reset, Status, Target, Work};
pub use library::PROVIDERS;
