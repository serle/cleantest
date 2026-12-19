//! The cases on a real GPU and the installed libraries, in a process of their own, which is ended
//! if it takes too long.
//!
//! They run where `CLEANTEST_CUDA_RIG` is set, as CUDA's own do; without it the test says so and
//! passes.

use std::{
    env, fs,
    panic::{AssertUnwindSafe, catch_unwind},
    process::Command,
};

use devlib::test_util::absent;
use worldports_host::Host;

use super::{bench::Both, cases};
use crate::cuda::real::{RIG, all_end_well};

/// What the child process runs: every case, twice, so that a descriptor the drivers did not close
/// is seen.
#[test]
#[ignore = "run by the other, in a process of its own"]
fn part() {
    // The loader unloads the driver with the last instance, and a process can load it some
    // seventeen times: each load takes thread-local storage that is never given back.
    let _kept = Both::open(&Host);
    let mut left = Vec::new();
    let mut failed = Vec::new();
    for _ in 0..2 {
        for (name, case) in cases::all() {
            let passed = catch_unwind(AssertUnwindSafe(|| case(&Host))).is_ok();
            println!("{}  {name}", if passed { "passed" } else { "FAILED" });
            if !passed {
                failed.push(name);
            }
        }
        left.push(fs::read_dir("/proc/self/fd").expect("procfs").count());
    }
    assert!(failed.is_empty(), "{failed:?}");
    assert_eq!(left[0], left[1], "descriptors open after the cases");
}

#[test]
fn the_real_libraries_share_a_gpu() {
    if env::var_os(RIG).is_none() {
        return absent("no rig is named in CLEANTEST_CUDA_RIG");
    }
    let mut own = Command::new(env::current_exe().expect("this test's program"));
    own.args(["--exact", "cuda_vulkan::real::part", "--ignored", "--nocapture"]);
    all_end_well(vec![("cases", own.spawn().expect("a process"))]);
}
