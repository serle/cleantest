//! The conformance cases of driven queues on the simulated cards, and on a real one under
//! `test_hw`.

mod processes;
mod program;
#[cfg(feature = "test_hw")]
mod real;

use cleantest_conformance::CaseEnd;
use cleantest_contract::{SimClock, SimWorld};
use cleantest_sim_mlx5dv::conformance::{Rig, Suite, simulated};

use crate::support::{each_seed, world_on};

/// Two cards of `driver` and both libraries, with what else the world's block says.
fn world(driver: &str, more: &str, name: &str) -> SimWorld {
    world_at(SimClock::at_zero(), driver, more, name)
}

fn world_at(clock: SimClock, driver: &str, more: &str, name: &str) -> SimWorld {
    let yaml = format!(
        "{{ host: {{ devices: [ {{ nic: {{ name: rdma0, driver: {driver}, address: 192.168.7.1 }} }}, \
           {{ nic: {{ name: rdma1, driver: {driver}, address: 192.168.7.2 }} }} ] }}, \
           links: [ {{ cable: [rdma0, rdma1], latency: [1us, 4us] }} ], libraries: {{ libibverbs.so.1: {{}}, libmlx5.so.1: {{}} }}{more} }}"
    );
    world_on(clock, &yaml, name)
}

/// Every case passes from `rdma0` to `to`.
#[track_caller]
fn judge(w: &SimWorld, to: &str) {
    let rig = format!("a: {{ device: rdma0, gid: 3 }}\nb: {{ device: {to}, gid: 3 }}\nidentity: {{ vendor: 0x02c9, part: 4127 }}");
    let report = Suite::new(Rig::from_yaml(&rig).expect("a rig")).run(&simulated(w));
    println!("{report}");
    report.assert_passed();
    assert_eq!(report.cases().iter().filter(|c| c.end == CaseEnd::Passed).count(), 14, "{report}");
}

/// The suite from `rdma0` to `to`, in scheduled runs.
fn passes(to: &'static str, name: &str) {
    each_seed(2, || world("mlx5_core", "", name), move |w, _| judge(w, to));
}

#[test]
fn a_simulated_connectx_passes_the_suite() {
    passes("rdma1", "direct-connectx");
}

#[test]
fn a_simulated_connectx_passes_the_suite_looped_back_on_one_port() {
    passes("rdma0", "direct-connectx-loop");
}

/// Where threads run free, on the machine's clock: whoever looks next moves the cards on.
#[test]
fn the_simulated_card_passes_the_suite_with_no_scheduler() {
    judge(&world_at(SimClock::machine(), "mlx5_core", "", "direct-free"), "rdma1");
}
