//! The libbpf conformance cases: an object's maps and programs, frames given to programs on a
//! port, and what each call refuses, judged by the same code on a real kernel and in a test world.
//!
//! ```no_run
//! use cleantest_conformance::RigError;
//! use cleantest_sim_bpf::conformance::{Cable, Judged, Rig, Suite};
//!
//! fn judge(world: &impl Judged, cable: &mut dyn Cable) -> Result<(), RigError> {
//!     let rig = Rig::from_yaml("{ port: dwxdp0, far: dwxdp1 }")?;
//!     Suite::new(rig).run(world, cable).assert_passed();
//!     Ok(())
//! }
//! # fn main() {}
//! ```
//!
//! The programs are real: `programs.bpf.c` beside these cases, built by clang. On a real kernel
//! they are verified and run; in a test world each has a rule that says the same of it
//! ([`simulated`]). So a case that passes on both is a frame that the program and the rule sent
//! the same way.
//!
//! The process needs `CAP_BPF`, `CAP_NET_ADMIN` and `CAP_NET_RAW`, and the port to itself: cases
//! attach and take off programs, for which a driver may rebuild its queues.
//!
//! # What a real kernel has passed
//!
//! All 19 cases, with libbpf 1.6.3 on Linux 7.0: on a veth pair, on a ConnectX-6 Lx (`mlx5_core`)
//! and on an E810 (`ice`), each card's far end in another network namespace.

mod cases;
mod frame;
mod simulated;

use cleantest_conformance::{Armed, RigError, SuiteReport, from_yaml};
use devlib_bpf::ShareXdpSockets;
use serde::Deserialize;

pub use simulated::{SimCable, simulated};

/// The world a suite judges: one whose `AF_XDP` sockets have descriptors, as a map of them takes.
pub trait Judged: Armed<World: ShareXdpSockets> {}

impl<A: Armed<World: ShareXdpSockets>> Judged for A {}

/// The port a suite attaches to.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rig {
    /// Its interface's name.
    pub port: String,
    /// The interface at the other end of the cable, where this process may attach a program to
    /// it too: a veth's end sends a frame back (`XDP_TX`) only to an end that runs one.
    #[serde(default)]
    pub far: Option<String>,
    /// The receive queue the suite's frames arrive on.
    #[serde(default)]
    pub queue: u32,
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

/// The cable of the port under test, and what came out of the port on each side of it, for frames
/// of Ethernet type `0x88B5` alone.
pub trait Cable {
    /// Sends `frame`, whole from its Ethernet header on, from the far end to the port.
    fn send(&mut self, frame: &[u8]);
    /// The frames the port gave to the kernel's stack since the last call: waits for `want` of
    /// them, and then a little longer for one too many.
    fn stack(&mut self, want: usize) -> Vec<Vec<u8>>;
    /// As [`stack`](Self::stack), for the frames that came back to the far end.
    fn back(&mut self, want: usize) -> Vec<Vec<u8>>;
    /// Waits until the cable carries frames again, after a program was attached or taken off.
    fn ready(&mut self) {}
}

/// The libbpf conformance cases over one rig.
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

    /// Runs every case in `armed`'s world, with `cable` at the port, and reports each. A library
    /// or a port that is not there is the report's one entry, `rig`.
    pub fn run<A: Judged>(&self, armed: &A, cable: &mut dyn Cable) -> SuiteReport {
        let mut report = SuiteReport::default();
        match cases::Bench::open(armed, &self.rig, cable) {
            Ok(mut bench) => {
                for (name, case) in cases::all::<A>() {
                    report.record(name, case(&mut bench));
                }
            }
            Err(stop) => report.record("rig", Err(stop)),
        }
        report
    }
}
