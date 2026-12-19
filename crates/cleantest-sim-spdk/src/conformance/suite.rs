//! The suite: [`Suite`], which starts the env layer and runs every case.

use std::ffi::CString;

use cleantest_conformance::{Armed, Stop, SuiteReport};
use devlib_dpdk::Eal;
use devlib_spdk::{Env, abi};
use worldports::World;

use super::{
    attached::Attached,
    bench::Bench,
    cases,
    rig::{Rig, Start},
    sharing::Sharing,
    stage::Stage,
    tables::{Eals, Library, Spdk},
};

/// The SPDK conformance cases over one rig.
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

    /// Runs every case in `armed`'s world, and reports each.
    ///
    /// A library that does not bind or start is the report's one entry, `rig`.
    ///
    /// It starts SPDK's env layer and ends it, which a process does once. Nothing else in the
    /// process may use SPDK or DPDK, and standard input must be no descriptor the process
    /// needs: DPDK may write to it.
    pub fn run<A: Armed>(&self, armed: &A) -> SuiteReport {
        let mut report = SuiteReport::default();
        match self.judge(armed, &mut report) {
            Ok(()) => {}
            Err(stop) => report.record("rig", Err(stop)),
        }
        report
    }

    fn judge<A: Armed>(&self, armed: &A, report: &mut SuiteReport) -> Result<(), Stop> {
        let world = armed.world();
        let unfit = |why: String| Stop::Environment(why);
        // DPDK first: SPDK's start loads files of DPDK's that a table must be bound before.
        let dpdk = match self.rig.start {
            Start::OverDpdk => Some(Eals::resolve(world).map_err(|e| unfit(format!("DPDK does not bind: {e}")))?),
            Start::Alone | Start::Pci => None,
        };
        let spdk = Spdk::resolve(world).map_err(|e| unfit(format!("SPDK does not bind: {e}")))?;
        for (name, case) in cases::before::<A>() {
            report.record(name, case(&spdk));
        }
        let eal = match &dpdk {
            Some(dpdk) => {
                let args = [&["--in-memory", "--no-telemetry", "--lcores", "0", "-m", "1024", "--log-level", "*:error"][..], &self.bus()].concat();
                // SAFETY: `run` asks of its caller that standard input is no descriptor it needs.
                Some(unsafe { Eal::init(dpdk, &args) }.map_err(|e| unfit(format!("DPDK does not start: {}", e.error())))?)
            }
            None => None,
        };
        let env = match &eal {
            Some(eal) => Env::over(&spdk, eal).map_err(|e| unfit(format!("the env layer does not start: {}", e.error())))?,
            None => self.start(&spdk)?,
        };
        // Only its own start can be told that there is no bus.
        let translates = self.rig.drive.is_some() || self.rig.start == Start::OverDpdk;
        let bench = Bench { armed, spdk, env, translates };
        let sharing = dpdk.as_ref().filter(|_| self.rig.port.is_some()).map(Sharing::new).transpose()?;
        for (name, case) in cases::all::<A>() {
            report.record(name, case(&bench));
        }
        if let Some(controller) = &self.rig.controller {
            report.record("spdk_probe", cases::probe(&bench, controller));
            match Attached::new(&bench, controller) {
                Ok(attached) => {
                    for (name, case) in cases::on_a_controller::<A>() {
                        report.record(name, case(&attached));
                    }
                    if let Some(sharing) = &sharing {
                        report.record("spdk_shared_map", cases::shared_map(&attached, sharing));
                    }
                    report.record("spdk_disconnect", cases::disconnect(attached));
                }
                Err(stop) => report.record("spdk_attach", Err(stop)),
            }
            if let Some(sharing) = &sharing {
                report.record("spdk_attach_over_a_shared_map", cases::attach_over_a_shared_map(&bench, controller, sharing));
            }
            self.judge_blocks(&bench, report);
            // Attached anew, and the last of all: it may not come back from this.
            report.record("spdk_gone", Attached::new(&bench, controller).and_then(cases::gone));
        }
        if self.rig.controller.is_none() {
            self.judge_blocks(&bench, report);
        }
        report.record("spdk_end", cases::end(bench));
        drop(eal);
        Ok(())
    }

    /// The cases on the subsystems, which start and stop once.
    fn judge_blocks<A: Armed>(&self, bench: &Bench<'_, A>, report: &mut SuiteReport) {
        let stage = match Stage::up(bench) {
            Ok(stage) => stage,
            Err(stop) => return report.record("spdk_subsystems", Err(stop)),
        };
        for (name, case) in cases::on_a_stage::<A>() {
            report.record(name, case(&stage));
        }
        if let Some(controller) = &self.rig.controller {
            report.record("spdk_bdev_of_a_drive", cases::blocks_of_a_drive(&stage, controller));
        }
        report.record("spdk_subsystems_stop", cases::stop(&stage));
    }

    /// The PCI bus, in DPDK's words.
    fn bus(&self) -> Vec<&str> {
        let devices: Vec<&str> = [&self.rig.drive, &self.rig.port].into_iter().flatten().flat_map(|at| ["-a", at]).collect();
        if devices.is_empty() { vec!["--no-pci"] } else { devices }
    }

    fn start<W: World>(&self, spdk: &Library<W>) -> Result<Env<W>, Stop> {
        let mut opts = abi::spdk_env_opts::sized();
        // SAFETY: the structure is zeros with its size set.
        unsafe { spdk.spdk_env_opts_init(&raw mut opts) };
        opts.name = c"cleantest-spdk".as_ptr();
        opts.mem_size = 256;
        if self.rig.start == Start::Pci {
            // Else it makes files in the huge pages' folder, which is root's. Without the second
            // option SPDK adds one of its own that contradicts the first.
            opts.hugepage_single_segments = true;
            opts.env_context = c"--in-memory".as_ptr().cast_mut().cast();
        }
        opts.no_huge = self.rig.start == Start::Alone;
        opts.no_pci = self.rig.drive.is_none();
        let mut drive = abi::spdk_pci_addr::default();
        if let Some(text) = &self.rig.drive {
            let words = CString::new(text.as_str()).map_err(|_| Stop::Environment(format!("{text:?} is no PCI address")))?;
            // SAFETY: a place for the address, and a C string.
            let read = unsafe { spdk.spdk_pci_addr_parse(&raw mut drive, words.as_ptr()) };
            if read != 0 {
                return Err(Stop::Environment(format!("{text} is no PCI address")));
            }
            (opts.num_pci_addr, opts.pci_allowed) = (1, &raw mut drive);
        }
        // SAFETY: the options are the library's own, with strings and one address that outlive the
        // call; `run` asks of its caller the rest.
        unsafe { Env::init(spdk, &opts) }.map_err(|e| Stop::Environment(format!("the env layer does not start: {}", e.error())))
    }
}
