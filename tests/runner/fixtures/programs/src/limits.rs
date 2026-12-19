//! An SPX options desk's position limits: its region from the environment, its limit per
//! strike from a file. Everything outside the type comes through its world: production writes
//! `Limits::new(cfg)` on the real machine, a test builds it in the test's world.
use std::path::PathBuf;

use cleantest_contract::{Report, sut, verb};
use serde::Deserialize;
use thiserror::Error;
use worldports::{Env, Fs, World};
use worldports_host::Host;

/// Where the limits are: `sut:` in a scenario.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LimitsConfig {
    /// The file holding the contracts allowed per strike.
    pub file: PathBuf,
}

/// Why the limits would not load.
#[derive(Clone, Debug, PartialEq, Eq, Error, Report)]
#[non_exhaustive]
pub enum NotLoaded {
    /// `DESK_REGION` is not set.
    #[error("`DESK_REGION` is not set")]
    NoRegion,
    /// The file could not be read: its errno.
    #[error("the limits file could not be read (errno {errno})")]
    Unreadable {
        /// The OS error number.
        errno: i32,
    },
    /// The file is not UTF-8 text.
    #[error("the limits file is not UTF-8 text")]
    NotText,
    /// The file does not hold a whole number of contracts.
    #[error("the limits file holds `{text}`, not a number of contracts")]
    Unparseable {
        /// What the file holds, trimmed.
        text: String,
    },
}

/// The desk's limits, loaded at construction. Its report is `region` and `per_strike` (the
/// world is the SUT's door to the outside, not its state: the derive leaves it out).
#[derive(Debug, Report)]
pub struct Limits<W: World = Host> {
    w: W,
    region: String,
    per_strike: u32,
}

impl Limits {
    /// Loads the limits on the real machine.
    ///
    /// # Errors
    ///
    /// [`NotLoaded::NoRegion`] when `DESK_REGION` is unset; [`NotLoaded::Unreadable`] or
    /// [`NotLoaded::NotText`] when the file cannot be read; [`NotLoaded::Unparseable`] when it
    /// holds no number.
    pub fn new(cfg: LimitsConfig) -> Result<Self, NotLoaded> {
        Self::in_world(Host, cfg)
    }
}

#[sut]
impl<W: World> Limits<W> {
    /// Loads the limits in world `w`.
    ///
    /// # Errors
    ///
    /// [`NotLoaded::NoRegion`] when `DESK_REGION` is unset; [`NotLoaded::Unreadable`] or
    /// [`NotLoaded::NotText`] when the file cannot be read; [`NotLoaded::Unparseable`] when it
    /// holds no number.
    pub fn in_world(w: W, cfg: LimitsConfig) -> Result<Self, NotLoaded> {
        let region = w.env().var("DESK_REGION").ok_or(NotLoaded::NoRegion)?;
        let text = w.fs().read_to_string(&cfg.file).map_err(|e| match e.raw_os_error() {
            Some(errno) => NotLoaded::Unreadable { errno },
            None => NotLoaded::NotText,
        })?;
        let text = text.trim();
        let per_strike = text.parse().map_err(|_| NotLoaded::Unparseable { text: text.to_owned() })?;
        Ok(Self { w, region, per_strike })
    }
    /// Allows `n` more contracts per strike.
    #[verb]
    pub fn raise(&mut self, n: u32) {
        self.per_strike += n;
    }
    /// Returns `true` when an order of `qty` contracts fits.
    #[must_use]
    #[verb]
    pub fn allows(&self, qty: u32) -> bool {
        qty <= self.per_strike
    }
}
