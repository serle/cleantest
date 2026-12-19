//! The other door: a test crate implements `Sut` by hand for a type that carries no
//! cleantest attribute at all. A newtype in the test crate keeps the orphan rule happy and keeps
//! everything out of the production crate. The same ladder of SPX strikes is scripted both
//! ways, by `#[verb]` (`Marked`) and by hand (`ByHand`), and the same scenario runs on each.
use cleantest::{Emit, Sink, prelude::*};
use serde::{Deserialize, Deserializer};

/// The production type: a ladder of strikes, with a cap. No cleantest attribute.
#[derive(Debug, Default, Deserialize)]
pub struct Ladder {
    strikes: Vec<u32>,
    cap: usize,
}
/// Why a strike is refused.
#[derive(Debug, Report)]
pub enum Full {
    /// The ladder holds `cap` strikes already.
    AtCap,
}
impl Ladder {
    /// Adds a strike.
    ///
    /// # Errors
    /// `AtCap` when the ladder is full.
    pub fn add(&mut self, strike: u32) -> Result<(), Full> {
        if self.strikes.len() == self.cap {
            return Err(Full::AtCap);
        }
        self.strikes.push(strike);
        Ok(())
    }
    /// How many strikes it holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.strikes.len()
    }
    /// Whether it holds none.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.strikes.is_empty()
    }
}

// ---- door 1: `#[sut]` and `#[verb]` on the type's own impl block (here a copy, `Marked`).

/// The same ladder, scripted by marking its verbs.
#[derive(Debug, Default, Deserialize, Report)]
pub struct Marked {
    strikes: Vec<u32>,
    cap: usize,
}
#[sut]
impl Marked {
    /// Adds a strike.
    ///
    /// # Errors
    /// `AtCap` when the ladder is full.
    #[verb]
    pub fn add(&mut self, strike: u32) -> Result<(), Full> {
        if self.strikes.len() == self.cap {
            return Err(Full::AtCap);
        }
        self.strikes.push(strike);
        Ok(())
    }
    /// How many strikes it holds.
    #[must_use]
    #[verb]
    pub fn count(&self) -> usize {
        self.strikes.len()
    }
}

// ---- door 2: `impl Sut` by hand, in the test crate. (door-2 begins)

/// The ladder, as a test drives it.
#[derive(Debug, Deserialize)]
#[serde(transparent)]
pub struct ByHand(Ladder);
/// Its steps.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LadderStep {
    /// `- add: 5800`.
    Add(u32),
    /// `- count`.
    Count,
}
impl Report for ByHand {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("strikes", &self.0.strikes);
            m.entry("cap", &self.0.cap);
        });
    }
}
impl Sut for ByHand {
    type Step = LadderStep;
    type Refusal = Full;
    fn from_sut<'de, D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Self::deserialize(d)
    }
    fn apply(&mut self, step: &LadderStep) -> Result<(), Full> {
        match step {
            LadderStep::Add(s) => self.0.add(*s),
            LadderStep::Count => Ok(()),
        }
    }
    fn perform(&mut self, step: &LadderStep, out: &mut Emit<'_>) -> Result<(), Full> {
        if let LadderStep::Count = step {
            out.output(&self.0.len());
        }
        self.apply(step)
    }
}
// (door-2 ends)

const SCRIPT: &str = "
sut: { strikes: [], cap: 2 }
steps:
  - add: 5800
  - add: 5850
  - add: 5900
    expect_error: AtCap
  - count:
    out: 2
expect: { strikes: [5800, 5850], cap: 2 }
";

#[test]
fn the_same_scenario_runs_through_either_door() {
    Marked::scenario(SCRIPT).run();
    ByHand::scenario(SCRIPT).run();
    assert!(Ladder::default().is_empty());
}
