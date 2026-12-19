//! A bank of temperature sensors that refuses readings outside its range.
use cleantest_contract::{Detail, Report, invariants, sut, verb};
use serde::Deserialize;
use thiserror::Error;

/// A bank of sensors with an accepted range.
#[derive(Debug, Deserialize, Report)]
pub struct Bank {
    min: f64,
    max: f64,
    #[serde(default)]
    accepted: u32,
}

/// Why a reading was refused.
#[derive(Debug, Error, Report)]
#[non_exhaustive]
pub enum Refused {
    /// Outside `min..=max`.
    #[error("sensor `{sensor}` read {celsius}, outside {min}..={max}")]
    OutOfRange {
        /// Which sensor.
        sensor: String,
        /// What it read.
        celsius: f64,
        /// The range's low end.
        min: f64,
        /// The range's high end.
        max: f64,
    },
}

#[sut]
impl Bank {
    /// Accepts one reading.
    ///
    /// # Errors
    ///
    /// [`Refused::OutOfRange`] outside the range.
    #[verb]
    pub fn read(&mut self, sensor: &str, celsius: f64) -> Result<(), Refused> {
        if !(self.min..=self.max).contains(&celsius) {
            return Err(Refused::OutOfRange {
                sensor: sensor.to_owned(),
                celsius,
                min: self.min,
                max: self.max,
            });
        }
        self.accepted += 1;
        Ok(())
    }
}

// The bank's one table of invariants: production calls `verify`, a scenario checks them all.
invariants!(Bank: range_is_ordered);

/// The range's low end is at most its high end.
fn range_is_ordered(b: &Bank, why: Detail<'_>) -> bool {
    let ok = b.min <= b.max;
    if !ok {
        write!(why, "min {} > max {}", b.min, b.max);
    }
    ok
}
