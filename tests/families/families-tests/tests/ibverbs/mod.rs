//! The verbs conformance cases on the simulated cards, and on a real one under `test_hw`.

mod card;
mod halves;
mod processes;
pub mod program;
#[cfg(feature = "test_hw")]
mod real;

use cleantest_conformance::{CaseEnd, SuiteReport};
use cleantest_contract::{SimClock, SimWorld};
use cleantest_sim_ibverbs::conformance::{Rig, Suite, simulated};

use crate::support::{each_seed, world_on};

/// A card model: its driver, its identity, the GID the suite sends from, and the cases it is
/// not able to run, which are those the real card is not either.
struct Model {
    driver: &'static str,
    identity: &'static str,
    gid: u8,
    absent: &'static [&'static str],
}

const CONNECTX: Model = Model {
    driver: "mlx5_core",
    identity: "{ vendor: 0x02c9, part: 4127 }",
    gid: 3,
    absent: &[],
};
const E810: Model = Model {
    driver: "ice",
    identity: "{ vendor: 0x8086, part: 5531 }",
    gid: 1,
    absent: &["verbs_window", "verbs_window_outlives_memory"],
};

impl Model {
    /// Two cards of the model, in one world.
    fn world(&self, name: &str) -> SimWorld {
        self.world_on(SimClock::at_zero(), name)
    }

    fn world_on(&self, clock: SimClock, name: &str) -> SimWorld {
        let Self { driver, .. } = self;
        let yaml = format!(
            "{{ host: {{ devices: [ {{ nic: {{ name: rdma0, driver: {driver}, address: 192.168.7.1 }} }}, \
               {{ nic: {{ name: rdma1, driver: {driver}, address: 192.168.7.2 }} }} ] }}, links: [ {{ cable: [rdma0, rdma1], latency: [1us, 4us] }} ], libraries: {{ libibverbs.so.1: {{}} }} }}"
        );
        world_on(clock, &yaml, name)
    }

    /// The suite from `rdma0` to `to`.
    fn suite(&self, to: &str) -> Suite {
        let Self { identity, gid, .. } = self;
        let rig = format!("a: {{ device: rdma0, gid: {gid} }}\nb: {{ device: {to}, gid: {gid} }}\nidentity: {identity}");
        Suite::new(Rig::from_yaml(&rig).expect("a rig"))
    }

    /// Every case passed but those the model is not able to run.
    #[track_caller]
    fn judge(&self, report: &SuiteReport) {
        println!("{report}");
        report.assert_passed();
        let not_run: Vec<_> = report.cases().iter().filter(|c| c.end != CaseEnd::Passed).map(|c| c.name).collect();
        assert_eq!(not_run, self.absent, "{report}");
        assert_eq!(report.cases().len(), 27, "{report}");
    }

    /// The suite in scheduled runs, where the clock moves as the program waits and every latency
    /// is drawn from the seed.
    fn passes(&'static self, to: &'static str, name: &str) {
        each_seed(8, || self.world(name), move |w, _| self.judge(&self.suite(to).run(&simulated(w))));
    }
}

/// Where threads run free, on the machine's clock: whoever looks next moves the cards on.
///
/// Slow by design: a card that never gives a dead peer up is watched for as long as a
/// program would wait.
mod slow {
    use super::{CONNECTX, E810, Model, SimClock, simulated};

    fn passes_free(model: &Model) {
        let w = model.world_on(SimClock::machine(), "verbs-free");
        model.judge(&model.suite("rdma1").run(&simulated(&w)));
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
    CONNECTX.passes("rdma1", "verbs-connectx");
}

#[test]
fn a_simulated_connectx_passes_the_suite_looped_back_on_one_port() {
    CONNECTX.passes("rdma0", "verbs-connectx-loop");
}

#[test]
fn a_simulated_e810_passes_the_suite() {
    E810.passes("rdma1", "verbs-e810");
}

#[test]
fn a_simulated_e810_passes_the_suite_looped_back_on_one_port() {
    E810.passes("rdma0", "verbs-e810-loop");
}
