//! The CUDA conformance cases on the simulated GPU, and on a real one under `test_hw`.

#[cfg(feature = "test_hw")]
mod beside;
mod processes;
#[cfg(feature = "test_hw")]
pub mod real;

use std::path::Path;

use cleantest_conformance::{CaseEnd, SuiteReport};
use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};
use cleantest_sim_cuda::conformance::{Rig, Suite, simulated};

use worldports::prelude::*;

use crate::support::world_from;

const WORLD: &str = "{ host: { devices: [ { gpu: { name: gpu0, driver: nvidia, uuid: GPU-7e0cbf16-3c7c-11f1-b0c4-0242ac120002 } } ] }, \
                     libraries: { libcuda.so.1: {} } }";
const RIG: &str = "{ device: 0, name: NVIDIA RTX A1000, driver: 13000 }";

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
        let ran = world_from(WORLD, name).run_scheduled(&RunSettings::seeded(seed), move |w| run(&w));
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    }
}

#[test]
fn a_simulated_gpu_passes_the_suite() {
    in_each_run("cuda-suite", |w| all_passed(&suite().run(&simulated(w)), 32));
}

#[test]
fn a_simulated_gpu_crashes_as_a_real_one_does() {
    in_each_run("cuda-crash", |w| all_passed(&suite().run_to_the_crash(&simulated(w)), 2));
}

#[test]
#[cfg_attr(miri, ignore = "real processes")]
fn two_simulated_processes_share_the_gpu_s_memory() {
    let w = world_from(WORLD, "cuda-share");
    w.fs().create_dir_all(Path::new("/run")).expect("a directory");
    let path = Path::new("/run/memory.sock");
    let child = w.fork_with(move |w| {
        all_passed(&suite().borrow_memory(&simulated(&w), path), 1);
        0
    });
    all_passed(&suite().lend_memory(&simulated(&w), path), 1);
    assert_eq!(child.value().as_i64(), Some(0));
}

/// A fault ends the third kernel and no other, and the library says so from then on.
#[test]
fn an_armed_kernel_crashes_in_its_turn() {
    let world = format!("{}, faults: {{ gpu0.kernel: {{ nth: 3, crash: true }} }} }}", WORLD.trim_end().trim_end_matches('}').trim_end());
    let ran = world_from(&world, "cuda-fault").run_scheduled(&RunSettings::seeded(1), |w| {
        let report = suite().run(&simulated(&w));
        let first = report.cases().iter().find(|c| c.end != CaseEnd::Passed).expect("a case the crash failed");
        // The cases before it launch two: the world refuses a third.
        assert_eq!(first.name, "gpu_memory_by_the_piece", "{report}");
        assert!(format!("{:?}", first.end).contains("ILLEGAL_ADDRESS"), "{report}");
    });
    assert_eq!(ran.end, RunEnded::Finished);
}
