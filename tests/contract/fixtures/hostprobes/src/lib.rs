//! Probes of the host's devices, for cleantest's own tests: what `requires: [gpu]` asks, and the
//! software device a library under `backend: software` runs over. A crate that simulates a
//! device's library declares such probes beside its fakes; this fixture declares them alone.
//!
//! ```text
//!  requires: [rdma]                               ──▶  probes: { rdma: has_rdma }
//!  libraries: { libibverbs.so.1: { backend: software } }
//!                                                 ──▶  the one probe of the block that states the file: rxe
//! ```

mod probes;

pub use probes::{DPDK_VDEV, HARDWARE, LAVAPIPE, RXE, lavapipe_icd};
