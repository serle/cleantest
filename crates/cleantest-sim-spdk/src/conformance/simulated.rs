//! The suite's world on the simulated library: [`simulated`].

use cleantest_conformance::Simulated;
use cleantest_sim::SimWorld;

use crate::{NvmeDrive, conformance::GONE};

/// A test world as the suite's: its drives can be taken away.
#[must_use]
pub const fn simulated(world: &SimWorld) -> Simulated<'_> {
    Simulated::new(world, provoke)
}

/// Brings `condition` about on the drive named `device`; whether there is such a drive and
/// condition.
fn provoke(world: &SimWorld, device: &str, condition: &str) -> bool {
    let Some((_, card)) = world.cards::<NvmeDrive>().into_iter().find(|(name, _)| name == device) else {
        return false;
    };
    if condition != GONE {
        return false;
    }
    world.on_card(card, NvmeDrive::remove);
    true
}
