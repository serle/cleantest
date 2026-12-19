//! A test world as the world a suite runs in: [`Simulated`].

use cleantest_sim::SimWorld;

use crate::{Armed, Told};

/// What brings about a condition on a device of the world: the world, the device's name and the
/// condition's; whether it did.
pub type Provoke = fn(&SimWorld, &str, &str) -> bool;

/// A test world that refuses what a suite asks it to and answers what its journal holds.
///
/// A family's suite names the conditions it may ask for, and the family's simulated card brings
/// them about: the function given to [`Simulated::new`].
#[derive(Debug)]
pub struct Simulated<'w> {
    world: &'w SimWorld,
    provoke: Provoke,
}

impl<'w> Simulated<'w> {
    /// `world`, with `provoke` to bring about the family's conditions.
    #[must_use]
    pub const fn new(world: &'w SimWorld, provoke: Provoke) -> Self {
        Self { world, provoke }
    }
}

impl Armed for Simulated<'_> {
    type World = SimWorld;

    fn world(&self) -> &SimWorld {
        self.world
    }

    fn refuse_next(&self, entry: &'static str, reason: &'static str) {
        self.world.refuse_next(entry, reason);
    }

    fn told(&self, entry: &'static str) -> Told {
        let mut told = Told::default();
        for line in self.world.journal().lines() {
            let Some(end) = line.strip_prefix(entry).and_then(|l| l.strip_prefix(" \u{2192} ")) else {
                continue;
            };
            told.entered += 1;
            if end.starts_with("ok") {
                told.succeeded += 1;
            } else if end.contains("(world.faults)") {
                told.refused += 1;
            } else {
                told.failed += 1;
            }
        }
        told
    }

    fn provoke(&self, device: &str, condition: &str) -> bool {
        (self.provoke)(self.world, device, condition)
    }
}
