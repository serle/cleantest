//! The NVML conformance cases: a counted start, a device by its UUID, its BAR1, and what each
//! refuses, judged by the same code on the real library and on the simulated one.
//!
//! ```no_run
//! use cleantest_conformance::{Armed, RigError};
//! use cleantest_sim_nvml::conformance::{Rig, Suite};
//!
//! fn judge(world: &impl Armed) -> Result<(), RigError> {
//!     let rig = Rig::from_yaml("{ uuid: GPU-4f3a91c2-7b60-4d5e-9a18-0c6d2e5fb713, bar1: 8589934592 }")?;
//!     Suite::new(rig).run(world).assert_passed();
//!     Ok(())
//! }
//! # fn main() {}
//! ```
//!
//! The suite reads, and changes nothing on the GPU. It needs the process's NVML to itself: one
//! case shuts the library down and looks that it is.
//!
//! # What a real card has passed
//!
//! Every case but `nvml_lost`, on an RTX A1000 with driver 580.196.07. Nothing takes a real GPU
//! off its bus on request, so what the simulated one answers then is the header's text and no
//! measurement.

mod cases;
mod simulated;

use cleantest_conformance::{Armed, RigError, SuiteReport, from_yaml};
use serde::Deserialize;

pub use cases::GPU_LOST;
pub use simulated::simulated;

/// The GPU a suite asks about.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rig {
    /// Its UUID, as the driver writes it (`GPU-` and 8-4-4-4-12 hex digits).
    pub uuid: String,
    /// The size of its BAR1 in bytes: the kernel's own, from the PCI device's `resource` file.
    pub bar1: u64,
}

impl Rig {
    /// Reads a rig from YAML, in the shape of this type.
    ///
    /// # Errors
    ///
    /// YAML that does not parse, or a key this type does not have; the message names it.
    pub fn from_yaml(text: &str) -> Result<Self, RigError> {
        from_yaml(text)
    }
}

/// The NVML conformance cases over one rig.
#[derive(Clone, Debug)]
pub struct Suite {
    rig: Rig,
}

impl Suite {
    /// The suite over `rig`.
    #[must_use]
    pub const fn new(rig: Rig) -> Self {
        Self { rig }
    }

    /// Runs every case in `armed`'s world and reports each. A library that does not bind is the
    /// report's one entry, `rig`.
    pub fn run<A: Armed>(&self, armed: &A) -> SuiteReport {
        let mut report = SuiteReport::default();
        match cases::Bench::open(armed, &self.rig) {
            Ok(bench) => {
                for (name, case) in cases::all::<A>() {
                    report.record(name, case(&bench));
                }
            }
            Err(stop) => report.record("rig", Err(stop)),
        }
        report
    }
}
