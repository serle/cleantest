//! The suite's world on the simulated cards: [`simulated`].

use cleantest_conformance::Simulated;
use cleantest_sim::SimWorld;

use crate::{
    RdmaNic,
    conformance::{DEVICE_FATAL, PORT_DOWN, PORT_UP},
};

/// A test world as the suite's: its cards can be made to die, and their ports taken
/// down.
#[must_use]
pub const fn simulated(world: &SimWorld) -> Simulated<'_> {
    Simulated::new(world, provoke)
}

/// Brings `condition` about on the card named `device`; whether there is such a card and
/// condition.
fn provoke(world: &SimWorld, device: &str, condition: &str) -> bool {
    let Some((_, card)) = world.cards::<RdmaNic>().into_iter().find(|(name, _)| name == device) else {
        return false;
    };
    world.on_card(card, |nic, out| {
        match condition {
            DEVICE_FATAL => nic.die(out),
            PORT_DOWN => nic.set_port(false, out),
            PORT_UP => nic.set_port(true, out),
            _ => return false,
        }
        true
    })
}
