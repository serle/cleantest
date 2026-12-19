//! Memory and semaphores that CUDA and Vulkan share on one GPU: the simulated one, and a real one
//! under `test_hw`.

pub mod bench;
mod cases;
mod misuse;
#[cfg(feature = "test_hw")]
mod real;

use std::{
    fs,
    sync::atomic::{AtomicU32, Ordering},
};

use cleantest_contract::{
    SimWorld,
    scheduled::{RunEnded, RunSettings},
};

use crate::support::world_from;

const WORLD: &str = "{ host: { devices: [ { gpu: { name: gpu0, driver: nvidia, uuid: GPU-7e0cbf16-3c7c-11f1-b0c4-0242ac120002 } } ] }, \
                     libraries: { libcuda.so.1: {}, libvulkan.so.1: {} } }";

/// `run` in scheduled runs, each with an order of its own.
#[track_caller]
fn in_each_run(seeds: u64, name: &str, run: impl Fn(&SimWorld) + Copy + Send + Sync + 'static) {
    for seed in 1..=seeds {
        let ran = world_from(WORLD, name).run_scheduled(&RunSettings::seeded(seed), move |w| run(&w));
        assert_eq!(ran.end, RunEnded::Finished, "seed {seed}");
    }
}

fn every_case(w: &SimWorld) {
    for (name, case) in cases::all() {
        println!("{name}");
        case(w);
        let said = w.take_declined();
        assert!(said.is_empty(), "{name}: {said:#?}");
    }
}

#[test]
fn the_simulated_libraries_share_a_gpu() {
    in_each_run(8, "cuda-vulkan", every_case);
}

/// The drivers have taken over and closed what they were given.
#[test]
fn the_simulated_libraries_leave_no_descriptor() {
    let open = || fs::read_dir("/proc/self/fd").expect("procfs").count();
    let mut left = Vec::new();
    for _ in 0..2 {
        in_each_run(1, "cuda-vulkan-descriptors", every_case);
        left.push(open());
    }
    assert_eq!(left[0], left[1], "descriptors open after the cases");
}

/// Vulkan copies a buffer while CUDA fills it, and nothing orders the two: in some orders the copy
/// has a part of each.
#[test]
fn an_unordered_copy_is_torn_in_some_orders() {
    static TORN: [AtomicU32; 2] = [const { AtomicU32::new(0) }; 2];
    in_each_run(48, "cuda-vulkan-torn", |w| {
        let (old, new) = misuse::unordered(w);
        TORN[usize::from(old > 0 && new > 0)].fetch_add(1, Ordering::Relaxed);
    });
    let [whole, torn] = [0, 1].map(|i| TORN[i].load(Ordering::Relaxed));
    assert!(whole > 0 && torn > 0, "{whole} whole copies, {torn} torn ones");
}

/// What the real driver takes without a word, and what it makes of it is undefined.
#[test]
fn a_program_that_misuses_an_import_is_told() {
    for (says, misuse) in misuse::all() {
        in_each_run(1, "cuda-vulkan-misuse", move |w| {
            misuse(w);
            let said = format!("{:?}", w.take_declined());
            assert!(said.contains(says), "{says}: {said}");
        });
    }
}
