//! The suite: [`Suite`], which opens the card, checks it, and runs every case.

use std::path::Path;

use cleantest_conformance::{Armed, Stop, SuiteReport};

use super::{bench::Bench, cases, rig::Rig};

/// The CUDA conformance cases over one GPU.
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

    /// Runs every case in `armed`'s world that leaves the process able to run the next, and
    /// reports each.
    ///
    /// A card that does not open, or is not the one it was declared to be, is the report's one
    /// entry, `rig`. The kernels run for microseconds, and none for more than some tens of
    /// milliseconds, so the card may be driving a display.
    pub fn run<A: Armed>(&self, armed: &A) -> SuiteReport {
        let mut report = SuiteReport::default();
        match Bench::open(armed, &self.rig) {
            Ok(bench) => {
                for (name, case) in cases::all::<A>() {
                    report.record(name, case(&bench));
                }
                let device = bench.device;
                let gpu = bench.gpu.clone();
                report.record("gpu_given_back", bench.close());
                report.record("gpu_context_reset", cases::reset::<A>(&gpu, device));
            }
            Err(stop) => report.record("rig", Err(stop)),
        }
        report
    }

    /// Runs the cases that need a process to themselves: what the library answers before it is
    /// started, and once a kernel has crashed. No later call in the process can use CUDA.
    pub fn run_to_the_crash<A: Armed>(&self, armed: &A) -> SuiteReport {
        let mut report = SuiteReport::default();
        report.record("gpu_not_started", cases::not_started(armed));
        match Bench::open(armed, &self.rig) {
            Ok(bench) => report.record("gpu_crash", cases::crash(&bench)),
            Err(stop) => report.record("rig", Err(stop)),
        }
        report
    }

    /// Shares an allocation with the process that runs [`Suite::borrow_memory`] with the same
    /// `path`, a socket file this makes.
    pub fn lend_memory<A: Armed>(&self, armed: &A, path: &Path) -> SuiteReport {
        self.alone(armed, "gpu_memory_lent", |bench| cases::lend(bench, path))
    }

    /// Opens and writes the allocation that another process shares at `path`.
    pub fn borrow_memory<A: Armed>(&self, armed: &A, path: &Path) -> SuiteReport {
        self.alone(armed, "gpu_memory_borrowed", |bench| cases::borrow(bench, path))
    }

    fn alone<A: Armed>(&self, armed: &A, name: &'static str, case: impl FnOnce(&Bench<'_, A>) -> Result<(), Stop>) -> SuiteReport {
        let mut report = SuiteReport::default();
        match Bench::open(armed, &self.rig) {
            Ok(bench) => {
                let ended = case(&bench);
                report.record(name, ended.and_then(|()| bench.close()));
            }
            Err(stop) => report.record("rig", Err(stop)),
        }
        report
    }
}
