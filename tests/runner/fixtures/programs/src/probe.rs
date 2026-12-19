//! A typestate probe: calibrate, then read.
use core::marker::PhantomData;

use cleantest_contract::{Detail, Report, invariants, sut, verb};
use serde::Deserialize;
use thiserror::Error;

/// Uncalibrated.
#[derive(Debug)]
pub enum Raw {}
/// Calibrated.
#[derive(Debug)]
pub enum Calibrated {}

/// A probe in state `S`.
#[sut(states = [Raw, Calibrated])] // the first is the start; writes `AnyProbe`
#[derive(Debug, Deserialize, Report)]
pub struct Probe<S> {
    sensor: String,
    offset: f64,
    #[serde(skip)]
    _s: PhantomData<S>,
}
#[sut(state)]
impl Probe<Raw> {
    /// Creates an uncalibrated probe.
    #[must_use]
    pub fn new(sensor: &str, offset: f64) -> Self {
        Self {
            sensor: sensor.to_owned(),
            offset,
            _s: PhantomData,
        }
    }
    /// Calibrates the probe, which changes its type.
    #[must_use]
    #[verb]
    pub fn calibrate(self, delta: f64) -> Probe<Calibrated> {
        Probe {
            sensor: self.sensor,
            offset: self.offset + delta,
            _s: PhantomData,
        }
    }
}
#[sut(state)]
impl Probe<Calibrated> {
    /// Returns a reading that borrows the probe.
    #[must_use]
    #[verb]
    pub fn read(&self, raw: f64) -> Reading<'_> {
        Reading {
            sensor: &self.sensor,
            celsius: raw + self.offset,
        }
    }
    /// Returns the offset.
    #[must_use]
    #[verb]
    pub fn offset(&self) -> f64 {
        self.offset
    }
    /// Zeroes the offset (a step of no argument).
    #[verb]
    pub fn zero(&mut self) {
        self.offset = 0.0;
    }
    /// Trims the offset by a small `delta` and returns the new offset; a trim larger than
    /// [`TRIM_LIMIT`] is refused (that is a recalibration, not a trim).
    ///
    /// # Errors
    ///
    /// [`TrimRefused::TooLarge`] when `|delta|` exceeds the limit; the offset is unchanged.
    #[verb]
    pub fn trim(&mut self, delta: f64) -> Result<f64, TrimRefused> {
        if delta.abs() > TRIM_LIMIT {
            return Err(TrimRefused::TooLarge { delta, limit: TRIM_LIMIT });
        }
        self.offset += delta;
        Ok(self.offset)
    }
}

/// The largest trim a calibrated probe accepts, in degrees.
pub const TRIM_LIMIT: f64 = 1.0;

/// Why a trim was refused.
#[derive(Debug, Error, Report)]
#[non_exhaustive]
pub enum TrimRefused {
    /// The trim is larger than the limit.
    #[error("a trim of {delta} is larger than the limit, {limit}")]
    TooLarge {
        /// The trim asked for.
        delta: f64,
        /// The largest trim accepted.
        limit: f64,
    },
}
/// A reading borrowing its probe.
#[derive(Debug, Report)]
pub struct Reading<'p> {
    sensor: &'p str,
    celsius: f64,
}
impl Reading<'_> {
    /// Returns the corrected temperature.
    #[must_use]
    pub fn celsius(&self) -> f64 {
        self.celsius
    }
}

/// Every state's offset is a number.
fn offset_is_finite<S>(p: &Probe<S>, why: Detail<'_>) -> bool {
    let ok = p.offset.is_finite();
    if !ok {
        write!(why, "offset {}", p.offset);
    }
    ok
}
invariants!(impl<S> Probe<S>: offset_is_finite);
