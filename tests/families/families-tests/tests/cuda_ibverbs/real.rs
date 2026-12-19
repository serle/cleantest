//! The cases on a real GPU and a real pair of ports, in a process of their own, which is ended if
//! it takes too long.
//!
//! They run where `CLEANTEST_CUDA_RIG` and `CLEANTEST_IBVERBS_RIG` are set, as each library's own
//! do; without them, or where the driver offers no dma-buf, the test says so and passes.

use std::{env, process::Command};

use cleantest_sim_ibverbs::conformance::Rig;
use devlib::test_util::absent;
use worldports_host::Host;

use super::cases;
use crate::cuda::real::{RIG, all_end_well};

const PORTS: &str = "CLEANTEST_IBVERBS_RIG";

#[test]
#[ignore = "run by the other, in a process of its own"]
fn part() {
    if !cases::is_offered(&Host) {
        return absent("the GPU exports no dma-buf: NVIDIA's open kernel module does");
    }
    let rig = Rig::from_yaml(&env::var(PORTS).expect("a rig")).expect("the rig reads");
    cases::all(&Host, (&rig.a, &rig.b));
    cases::all(&Host, (&rig.b, &rig.a));
    println!("passed: the GPU's memory went between {} and {}, both ways", rig.a.device, rig.b.device);
}

#[test]
fn a_real_gpu_s_memory_goes_from_card_to_card() {
    if env::var_os(RIG).is_none() || env::var_os(PORTS).is_none() {
        return absent("no rig is named in CLEANTEST_CUDA_RIG and CLEANTEST_IBVERBS_RIG");
    }
    let mut own = Command::new(env::current_exe().expect("this test's program"));
    own.args(["--exact", "cuda_ibverbs::real::part", "--ignored", "--nocapture"]);
    all_end_well(vec![("cases", own.spawn().expect("a process"))]);
}
