//! The DPDK conformance cases on the simulated cards, and on a real one under `test_hw`.

mod card;
mod processes;
pub mod program;
#[cfg(feature = "test_hw")]
mod real;

use cleantest_conformance::{CaseEnd, SuiteReport};
use cleantest_contract::{SimClock, SimWorld};
use cleantest_sim_dpdk::conformance::{Rig, Suite, simulated};

use crate::support::{each_seed, world_on};

/// A card model: its driver, and the cases nobody has seen a real card of it do.
struct Model {
    driver: &'static str,
    not_run: &'static [&'static str],
}

const CONNECTX: Model = Model { driver: "mlx5_pci", not_run: &[] };
const E810: Model = Model {
    driver: "net_ice",
    not_run: &["dpdk_unmapped_memory"],
};

/// Two cards of `driver` on one cable and the library, with `faults` armed.
fn cards(driver: &str, faults: &str, name: &str) -> SimWorld {
    cards_on(SimClock::at_zero(), driver, faults, name)
}

/// [`cards`], on `clock`.
fn cards_on(clock: SimClock, driver: &str, faults: &str, name: &str) -> SimWorld {
    let yaml = format!(
        "{{ host: {{ devices: [ {{ nic: {{ name: wire0, driver: {driver}, pci: \"0000:01:00.0\" }} }}, \
           {{ nic: {{ name: wire1, driver: {driver}, pci: \"0000:01:00.1\" }} }} ] }}, \
           links: [ {{ cable: [wire0, wire1], mtu: 9978, latency: 1us }} ], \
           libraries: {{ librte_eal.so.26: {{}}, librte_mempool.so.26: {{}}, librte_mbuf.so.26: {{}}, librte_ethdev.so.26: {{}} }}, \
           faults: {{ {faults} }} }}"
    );
    world_on(clock, &yaml, name)
}

impl Model {
    /// Every case passed but those no real card was seen to do.
    #[track_caller]
    fn judge(&self, report: &SuiteReport) {
        println!("{report}");
        report.assert_passed();
        let not_run: Vec<_> = report.cases().iter().filter(|c| c.end != CaseEnd::Passed).map(|c| c.name).collect();
        assert_eq!(not_run, self.not_run, "{report}");
        assert_eq!(report.cases().len(), 39, "{report}");
    }

    fn suite(&self) -> Suite {
        let rig = format!("{{ port: 0000:01:00.0, driver: {}, far: 0000:01:00.1 }}", self.driver);
        Suite::new(Rig::from_yaml(&rig).expect("a rig"))
    }

    /// The suite in scheduled runs, where the clock moves as the program waits and every latency
    /// is drawn from the seed.
    fn passes(&'static self, name: &str) {
        each_seed(8, || cards(self.driver, "", name), |w, _| self.judge(&self.suite().run(&simulated(w))));
    }
}

/// Where threads run free, on the machine's clock: a frame is carried by whoever looks next.
///
/// Slow by design: a port's link takes as long to come up as a real card's, and the cases
/// sleep it out.
mod slow {
    use super::{CONNECTX, E810, Model, SimClock, cards_on, simulated};

    fn passes_free(model: &Model) {
        let w = cards_on(SimClock::machine(), model.driver, "", "dpdk-free");
        model.judge(&model.suite().run(&simulated(&w)));
    }

    #[test]
    fn a_connectx_passes_the_suite_with_no_scheduler() {
        passes_free(&CONNECTX);
    }

    #[test]
    fn an_e810_passes_the_suite_with_no_scheduler() {
        passes_free(&E810);
    }
}

#[test]
fn a_simulated_connectx_passes_the_suite() {
    CONNECTX.passes("dpdk-connectx");
}

#[test]
fn a_simulated_e810_passes_the_suite() {
    E810.passes("dpdk-e810");
}
