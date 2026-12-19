//! The suite: [`Suite`], which opens the card, checks it, and runs every case.

use std::path::Path;

use cleantest_conformance::{Armed, Stop, SuiteReport};
use worldports::ShareFds;

use super::{bench::Bench, cases, rig::Rig};

/// The condition the last case asks of [`Armed::provoke`]: the card is gone, with every device
/// made on it.
pub const DEVICE_LOST: &str = "device_lost";

/// The Vulkan conformance cases over one GPU.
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

    /// Runs every case in `armed`'s world and reports each.
    ///
    /// A card that does not open, or is not the one it was declared to be, is the report's one
    /// entry, `rig`. The cases only copy and fill, and none takes more than some megabytes or
    /// milliseconds, so the card may be driving a display.
    pub fn run<A: Armed<World: ShareFds>>(&self, armed: &A) -> SuiteReport {
        let mut report = SuiteReport::default();
        match Bench::open(armed, &self.rig) {
            Ok(bench) => {
                for (name, case) in cases::all::<A>() {
                    report.record(name, case(&bench));
                }
            }
            Err(stop) => report.record("rig", Err(stop)),
        }
        report
    }

    /// Writes an allocation that the process that runs [`Suite::borrow_memory`] with the same
    /// `path`, a socket file this makes, has open and watches.
    pub fn lend_memory<A: Armed<World: ShareFds>>(&self, armed: &A, path: &Path) -> SuiteReport {
        self.alone(armed, "vk_memory_lent", |bench| cases::lend(bench, path))
    }

    /// Opens the allocation that another process shares at `path`, and copies from it once that
    /// process says it is written.
    pub fn borrow_memory<A: Armed<World: ShareFds>>(&self, armed: &A, path: &Path) -> SuiteReport {
        self.alone(armed, "vk_memory_borrowed", |bench| cases::borrow(bench, path))
    }

    fn alone<A: Armed>(&self, armed: &A, name: &'static str, case: impl FnOnce(&Bench<'_, A>) -> Result<(), Stop>) -> SuiteReport {
        let mut report = SuiteReport::default();
        let ended = Bench::open(armed, &self.rig);
        match ended {
            Ok(bench) => report.record(name, case(&bench)),
            Err(stop) => report.record("rig", Err(stop)),
        }
        report
    }
}
