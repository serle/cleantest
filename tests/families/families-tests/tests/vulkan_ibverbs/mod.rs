//! Memory that Vulkan exports, under a network card: the simulated ones, and real ones under
//! `test_hw`.

mod cases;
#[cfg(feature = "test_hw")]
mod real;

use cleantest_sim_ibverbs::conformance::Port;

use crate::support::world_from;

#[test]
fn a_card_takes_vulkan_s_host_memory_alone() {
    for (driver, gid) in [("mlx5_core", 3), ("ice", 1)] {
        let yaml = format!(
            "{{ host: {{ devices: [ {{ gpu: {{ name: gpu0, driver: nvidia, uuid: GPU-7e0cbf16-3c7c-11f1-b0c4-0242ac120002 }} }}, \
               {{ nic: {{ name: rdma0, driver: {driver}, address: 192.168.7.1 }} }} ] }}, \
               libraries: {{ libcuda.so.1: {{}}, libvulkan.so.1: {{}}, libibverbs.so.1: {{}} }} }}"
        );
        cases::all(&world_from(&yaml, "vulkan-ibverbs"), &Port { device: "rdma0".into(), gid });
    }
}
