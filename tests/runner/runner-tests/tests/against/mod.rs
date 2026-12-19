//! The differential and generated lane: `.against` a model, `generate:`
//! with shrinking, and the regression corpus the ring's directory runs.
use cleantest::{Scenario, each_file};

use self::{models::Reference, sample::Ring};

mod cover;
mod differential;
mod generated;
mod models;
mod sample;

/// The ring's directory: its hand scenarios and its generated batch, run against the model, and
/// its `regressions/`, run as a nested module (`ring::regressions::<stem>`).
#[each_file("tests/scenarios/ring")]
fn ring(s: Scenario<Ring>) {
    s.against::<Reference>().run();
}
