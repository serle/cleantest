//! The suite's world on the simulated card: [`simulated`].

use cleantest_conformance::Simulated;
use cleantest_sim::SimWorld;

use super::DEVICE_LOST;
use crate::Gpu;

/// A test world as the suite's: its card can be taken away.
#[must_use]
pub const fn simulated(world: &SimWorld) -> Simulated<'_> {
    Simulated::new(world, provoke)
}

/// Brings `condition` about on the card whose UUID is `device`; whether there is such a card and
/// condition.
fn provoke(world: &SimWorld, device: &str, condition: &str) -> bool {
    let is = |card| world.on_card(card, |gpu: &mut Gpu, _| gpu.uuid.ends_with(device));
    let found = world.cards::<Gpu>().into_iter().map(|(_, card)| card).find(|card| is(*card));
    let Some(card) = found.filter(|_| condition == DEVICE_LOST) else { return false };
    world.on_card(card, |gpu, _| gpu.lose_all());
    true
}
