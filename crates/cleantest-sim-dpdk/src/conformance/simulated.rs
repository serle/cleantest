//! The suite's world on the simulated cards: [`simulated`].

use cleantest_conformance::Simulated;
use cleantest_sim::SimWorld;

/// A test world as the suite's. The cases bring nothing about on a card but by DPDK's calls.
#[must_use]
pub const fn simulated(world: &SimWorld) -> Simulated<'_> {
    Simulated::new(world, |_, _, _| false)
}
