//! A bounded watchlist of SPX strikes.
use cleantest_contract::{Report, sut, verb};
use serde::Deserialize;
use thiserror::Error;

/// A bounded watchlist of SPX strikes, kept in the order they were added.
#[derive(Debug, Deserialize, Report)]
// Under the kind-dispatch enum (`#[serde(tag = "kind")]`) serde buffers the content, so only the
// type itself can refuse a misspelt key.
#[serde(deny_unknown_fields)]
pub struct Watchlist {
    capacity: usize,
    #[serde(default)]
    strikes: Vec<u32>,
}

/// Why the watchlist refused a step.
#[derive(Debug, Error, Report)]
#[non_exhaustive]
pub enum Refused {
    /// It holds `capacity` strikes already.
    #[error("the watchlist is full")]
    Full,
    /// The strike is already listed.
    #[error("strike {strike} is already listed")]
    Listed {
        /// The strike.
        strike: u32,
    },
}

impl Watchlist {
    /// A watchlist holding `strikes` (the harness's seam).
    #[cfg(any(test, feature = "harness"))]
    pub(crate) fn seeded(capacity: usize, strikes: Vec<u32>) -> Self {
        Self { capacity, strikes }
    }
}

#[sut]
impl Watchlist {
    /// Adds a strike.
    ///
    /// # Errors
    ///
    /// [`Refused::Full`] at capacity; [`Refused::Listed`] for a strike already listed.
    #[verb]
    pub fn add(&mut self, strike: u32) -> Result<(), Refused> {
        if self.strikes.contains(&strike) {
            return Err(Refused::Listed { strike });
        }
        if self.strikes.len() == self.capacity {
            return Err(Refused::Full);
        }
        self.strikes.push(strike);
        Ok(())
    }
    /// Removes a strike, if listed.
    #[verb]
    pub fn remove(&mut self, strike: u32) {
        self.strikes.retain(|&s| s != strike);
    }
    /// Takes the lowest strike out: a verb of no argument whose return value is the step's `out:`.
    #[verb]
    pub fn take_lowest(&mut self) -> Option<u32> {
        let (i, _) = self.strikes.iter().enumerate().min_by_key(|(_, s)| **s)?;
        Some(self.strikes.remove(i))
    }
    /// Moves a strike: a verb of two arguments takes a map, `- roll: { from: 5000, to: 5050 }`.
    ///
    /// # Errors
    ///
    /// As [`Watchlist::add`].
    #[verb]
    pub fn roll(&mut self, from: u32, to: u32) -> Result<(), Refused> {
        self.remove(from);
        self.add(to)
    }
    /// Notes a label and returns its length: a `&str` argument arrives as an owned string and is lent to the verb.
    #[verb]
    pub fn note(&mut self, text: &str) -> usize {
        text.len()
    }
    /// Removes every strike (no `#[verb]`, so no step).
    pub fn clear(&mut self) {
        self.strikes.clear();
    }
    /// Keeps the strikes `keep` accepts and returns how many went: it takes a function, so it is
    /// no verb (a step that takes one is performed by the test, in the listed-steps form).
    pub fn retain(&mut self, mut keep: impl FnMut(u32) -> bool) -> usize {
        let before = self.strikes.len();
        self.strikes.retain(|&s| keep(s));
        before - self.strikes.len()
    }
    /// Returns how many strikes are listed (a query: a marked `&self` method is a step whose output is
    /// its `out:`).
    #[must_use]
    #[verb]
    pub fn len(&self) -> usize {
        self.strikes.len()
    }
    /// Returns `true` when none is listed.
    #[must_use]
    #[verb]
    pub fn is_empty(&self) -> bool {
        self.strikes.is_empty()
    }
}
