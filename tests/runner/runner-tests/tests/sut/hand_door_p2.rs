//! P2's SUT through the other door: `impl Sut` by hand for `Watchlist`'s three steps, in
//! the test crate. The lines between the markers are what a hand adapter costs. P2's own test
//! runs on it unchanged.
use cleantest::{Emit, Sink, prelude::*};
use programs::watchlist::{Refused, Watchlist};
use serde::{Deserialize, Deserializer};

// (hand-p2 begins)
#[derive(Debug, Deserialize)]
#[serde(transparent)]
pub struct ByHand(Watchlist);
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WatchlistStep {
    Add(u32),
    Remove(u32),
    TakeLowest,
}
impl Report for ByHand {
    fn report(&self, out: Sink<'_>) {
        self.0.report(out);
    }
}
impl Sut for ByHand {
    type Step = WatchlistStep;
    type Refusal = Refused;
    fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::deserialize(d)
    }
    fn apply(&mut self, step: &WatchlistStep) -> Result<(), Refused> {
        match step {
            WatchlistStep::Add(s) => self.0.add(*s),
            WatchlistStep::Remove(s) => {
                self.0.remove(*s);
                Ok(())
            }
            WatchlistStep::TakeLowest => {
                self.0.take_lowest();
                Ok(())
            }
        }
    }
    fn perform(&mut self, step: &WatchlistStep, out: &mut Emit<'_>) -> Result<(), Refused> {
        if let WatchlistStep::TakeLowest = step {
            out.output(&self.0.take_lowest());
            return Ok(());
        }
        self.apply(step)
    }
}
// (hand-p2 ends)

#[test]
fn p2_runs_through_the_hand_door() {
    ByHand::scenario(
        r"
        sut: { capacity: 2 }
        steps:
          - add: 5000
          - add: 5050
          - add: 5100
            expect_error: Full
          - remove: 5000
          - take_lowest:
            out: 5050
        expect: { capacity: 2, strikes: [] }
        ",
    )
    .run();
}
