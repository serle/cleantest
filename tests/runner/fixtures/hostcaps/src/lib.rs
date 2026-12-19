//! Probes of the host's devices, for the runner's tests: the names `requires:` finds in a
//! linked crate, and the software device a library under `backend: software` runs over.
//!
//! ```text
//!  requires: [rdma]  ──▶  probes: { rdma: has_rdma }     the test runs, or is skipped with the reason
//! ```

mod probes;

pub use probes::{HARDWARE, RXE};
