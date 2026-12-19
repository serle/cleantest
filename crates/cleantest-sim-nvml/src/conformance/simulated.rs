//! The suite's world on the simulated GPU: [`simulated`].

use core::time::Duration;

use cleantest_conformance::Simulated;
use cleantest_sim::SimWorld;

use crate::conformance::GPU_LOST;

/// A test world as the suite's: its GPUs can be lost.
#[must_use]
pub const fn simulated(world: &SimWorld) -> Simulated<'_> {
    Simulated::new(world, provoke)
}

/// Brings `condition` about on the GPU whose UUID is `uuid`; whether there is such a GPU and
/// condition.
fn provoke(world: &SimWorld, uuid: &str, condition: &str) -> bool {
    let memories = world.memories();
    let known = condition == GPU_LOST && memories.gpus().iter().any(|g| g == uuid);
    if known {
        memories.fault(uuid, Duration::ZERO);
    }
    known
}
