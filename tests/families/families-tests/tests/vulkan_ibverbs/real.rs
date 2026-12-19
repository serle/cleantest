//! On a real GPU and a real pair of ports, where `CLEANTEST_VULKAN_RIG` and
//! `CLEANTEST_IBVERBS_RIG` are set; without them the test says so and passes.

use std::env;

use cleantest_sim_ibverbs::conformance::Rig;
use devlib::test_util::absent;
use worldports_host::Host;

use super::cases;

#[test]
fn a_real_card_takes_vulkan_s_host_memory_alone() {
    let (Ok(_), Ok(ports)) = (env::var("CLEANTEST_VULKAN_RIG"), env::var("CLEANTEST_IBVERBS_RIG")) else {
        return absent("no rig is named in CLEANTEST_VULKAN_RIG and CLEANTEST_IBVERBS_RIG");
    };
    let rig = Rig::from_yaml(&ports).expect("the rig reads");
    for port in [&rig.a, &rig.b] {
        cases::all(&Host, port);
        println!("passed: {} takes the host's memory from Vulkan, and not the GPU's", port.device);
    }
}
