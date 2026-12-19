//! The suite's world on the simulated card: [`simulated`].

use cleantest_conformance::Simulated;
use cleantest_sim::SimWorld;

use super::kernels::twins;

/// A test world as the suite's: every card of it knows the kernels the cases launch.
#[must_use]
pub fn simulated(world: &SimWorld) -> Simulated<'_> {
    for twin in twins() {
        twin.register(world);
    }
    Simulated::new(world, |_, _, _| false)
}
