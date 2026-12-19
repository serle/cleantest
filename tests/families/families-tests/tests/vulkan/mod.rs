//! The Vulkan conformance cases on the simulated GPU, and on a real one under `test_hw`.

mod card;
mod processes;
mod program;
#[cfg(feature = "test_hw")]
mod real;

use std::{fs, path::Path};

use cleantest_conformance::{CaseEnd, SuiteReport};
use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use cleantest_sim_vulkan::conformance::{Rig, Suite, simulated};
use worldports::prelude::*;

use crate::support::world_from;

const RIG: &str = "{ device: 0, name: NVIDIA RTX A1000, driver: 580.196.07 }";

/// A world with one GPU and the loader, and `faults` armed.
fn world(faults: &str, name: &str) -> SimWorld {
    let gpu = "{ name: gpu0, driver: nvidia, uuid: GPU-7e0cbf16-3c7c-11f1-b0c4-0242ac120002 }";
    let yaml = format!("{{ host: {{ devices: [ {{ gpu: {gpu} }} ] }}, libraries: {{ libvulkan.so.1: {{}} }}, faults: {{ {faults} }} }}");
    world_from(&yaml, name)
}

fn suite() -> Suite {
    Suite::new(Rig::from_yaml(RIG).expect("a rig"))
}

/// Every one of `count` cases passed: the simulated card has all the real one has.
#[track_caller]
fn all_passed(report: &SuiteReport, count: usize) {
    println!("{report}");
    report.assert_passed();
    assert!(report.cases().iter().all(|c| c.end == CaseEnd::Passed), "{report}");
    assert_eq!(report.cases().len(), count, "{report}");
}

/// `run` in scheduled runs, where the clock moves as the program waits and every latency is drawn
/// from the seed.
#[track_caller]
fn in_each_run(name: &str, run: impl Fn(&SimWorld) + Copy + Send + Sync + 'static) {
    for seed in 1..=8 {
        let ran = world("", name).run_scheduled(&RunSettings::seeded(seed), move |w| run(&w));
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    }
}

/// How many descriptors this process has open.
fn descriptors() -> usize {
    fs::read_dir("/proc/self/fd").expect("procfs").count()
}

/// Runs the suite twice: the driver has taken over every descriptor it was given and closed it, so
/// the second run leaves no more open than the first.
#[track_caller]
fn leaves_no_descriptor(suite: impl Fn()) {
    suite();
    let before = descriptors();
    suite();
    assert_eq!(descriptors(), before, "descriptors open after the suite");
}

#[test]
fn a_simulated_suite_leaves_no_descriptor() {
    leaves_no_descriptor(|| {
        let run = |w: SimWorld| all_passed(&suite().run(&simulated(&w)), 38);
        let ran = world("", "vulkan-descriptors").run_scheduled(&RunSettings::seeded(1), run);
        assert_eq!(ran.end, RunEnded::Finished);
    });
}

#[test]
fn a_simulated_gpu_passes_the_suite() {
    in_each_run("vulkan-suite", |w| all_passed(&suite().run(&simulated(w)), 38));
}

#[test]
#[cfg_attr(miri, ignore = "real processes")]
fn two_simulated_processes_share_the_gpu_s_memory() {
    let w = world("", "vulkan-share");
    w.fs().create_dir_all(Path::new("/run")).expect("a directory");
    let path = Path::new("/run/memory.sock");
    let child = w.fork_with(move |w| {
        all_passed(&suite().borrow_memory(&simulated(&w), path), 1);
        0
    });
    all_passed(&suite().lend_memory(&simulated(&w), path), 1);
    assert_eq!(child.value().as_i64(), Some(0));
}
