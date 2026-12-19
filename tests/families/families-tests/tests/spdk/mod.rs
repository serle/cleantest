//! The SPDK conformance cases on the simulated library, and on the real one under `test_hw`.

mod blocks;
mod drive;
mod processes;
#[cfg(feature = "test_hw")]
mod real;
#[cfg(feature = "test_hw")]
mod target;

use cleantest_conformance::{CaseEnd, SuiteReport};
use cleantest_contract::SimWorld;
use cleantest_sim_spdk::conformance::{Rig, Suite, simulated};

use crate::support::{each_seed, world_from};

/// The library, DPDK for a start over it, a drive on the bus and one behind a target. Each file
/// brings in the rest of its set.
const WORLD: &str = "
libraries: { libspdk_env_dpdk.so.16.1: {}, librte_ethdev.so.26: {} }
host:
  devices:
    - nic: { name: wire0, driver: net_ice, pci: 0000:21:00.1 }
    - nvme: { name: nvme0, pci: 0000:41:00.0, serial: SIMBUS01, blocks: 65536 }
    - nvme:
        name: far0
        serial: SIMTCP01
        blocks: 32768
        target: { address: 127.0.0.1, port: 4420, nqn: nqn.2016-06.io.spdk:one }
";

fn library(name: &str) -> SimWorld {
    world_from(WORLD, name)
}

/// The rig's drive on the bus, and its drive behind a target.
const BUS: &str = "{ at: 'trtype:PCIe traddr:0000:41:00.0', name: nvme0, serial: SIMBUS01, block_size: 512, blocks: 65536, may_write: true }";
const FAR: &str = "{ at: 'trtype:TCP adrfam:IPv4 traddr:127.0.0.1 trsvcid:4420 subnqn:nqn.2016-06.io.spdk:one', name: far0, serial: SIMTCP01, block_size: 512, blocks: 32768, may_write: true }";

#[track_caller]
fn judge(report: &SuiteReport, cases: usize) {
    println!("{report}");
    report.assert_passed();
    assert!(report.cases().iter().all(|c| c.end == CaseEnd::Passed), "{report}");
    assert_eq!(report.cases().len(), cases, "{report}");
}

/// The suite over `rig`, in scheduled runs.
fn passes(rig: &str, name: &str, cases: usize) {
    let rig = Rig::from_yaml(rig).expect("a rig");
    each_seed(8, || library(name), move |w, _| judge(&Suite::new(rig.clone()).run(&simulated(w)), cases));
}

#[test]
fn the_env_layer_alone_passes_the_suite() {
    passes("{ start: alone }", "spdk-alone", 23);
}

#[test]
fn the_env_layer_with_the_pci_bus_passes_the_suite() {
    passes("{ start: pci, drive: 0000:41:00.0 }", "spdk-pci", 23);
}

#[test]
fn the_env_layer_over_dpdk_passes_the_suite() {
    passes("{ start: over_dpdk, drive: 0000:41:00.0 }", "spdk-over-dpdk", 23);
    passes("{ start: over_dpdk }", "spdk-over-dpdk-without-a-bus", 23);
}

#[test]
fn a_drive_on_the_bus_passes_the_suite() {
    passes(&format!("{{ start: pci, drive: 0000:41:00.0, controller: {BUS} }}"), "spdk-drive", 49);
    passes(&format!("{{ start: over_dpdk, drive: 0000:41:00.0, controller: {BUS} }}"), "spdk-drive-over-dpdk", 49);
}

#[test]
fn a_drive_and_a_port_share_one_map() {
    passes(&format!("{{ start: over_dpdk, drive: 0000:41:00.0, port: 0000:21:00.1, controller: {BUS} }}"), "spdk-shared", 51);
}

#[test]
fn a_drive_behind_a_target_passes_the_suite() {
    passes(&format!("{{ start: alone, controller: {FAR} }}"), "spdk-target", 49);
    passes(&format!("{{ start: pci, drive: 0000:41:00.0, controller: {FAR} }}"), "spdk-target-and-a-bus", 49);
}
