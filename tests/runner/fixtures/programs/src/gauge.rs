//! A gauge whose scaled state is generic over its unit, `Gauge<Scaled<U>>`, and whose zeroing
//! is awaited: a generic state listed as its instances, and an async verb.
use core::{future::ready, marker::PhantomData};

use cleantest_contract::{Report, sut, verb};
use serde::Deserialize;

/// Not scaled.
#[derive(Debug)]
pub enum Raw {}
/// Scaled to unit `U`.
#[derive(Debug)]
pub struct Scaled<U>(PhantomData<U>);
/// Degrees Celsius.
#[derive(Debug)]
pub enum Celsius {}
/// Degrees Fahrenheit.
#[derive(Debug)]
pub enum Fahrenheit {}

/// A unit a gauge scales to.
pub trait Unit {
    /// Its name in a report.
    const NAME: &'static str;
    /// Returns a raw count in this unit.
    fn scale(count: i64) -> f64;
}
impl Unit for Celsius {
    const NAME: &'static str = "C";
    #[expect(clippy::cast_precision_loss, reason = "counts are small")]
    fn scale(count: i64) -> f64 {
        count as f64 / 10.0
    }
}
impl Unit for Fahrenheit {
    const NAME: &'static str = "F";
    #[expect(clippy::cast_precision_loss, reason = "counts are small")]
    fn scale(count: i64) -> f64 {
        count as f64 / 10.0 * 9.0 / 5.0 + 32.0
    }
}

/// A gauge in state `S`.
#[sut(states = [Raw, Scaled<Celsius>, Scaled<Fahrenheit>], awaited)]
#[derive(Debug, Deserialize, Report)]
pub struct Gauge<S> {
    count: i64,
    #[serde(skip)]
    zeroed: u32,
    #[serde(skip)]
    _s: PhantomData<fn() -> S>,
}

impl<S> Gauge<S> {
    fn into_state<T>(self) -> Gauge<T> {
        Gauge {
            count: self.count,
            zeroed: self.zeroed,
            _s: PhantomData,
        }
    }
}

#[sut(state)]
impl Gauge<Raw> {
    /// Scales to Celsius.
    #[must_use]
    #[verb]
    pub fn in_celsius(self) -> Gauge<Scaled<Celsius>> {
        self.into_state()
    }
    /// Scales to Fahrenheit.
    #[must_use]
    #[verb]
    pub fn in_fahrenheit(self) -> Gauge<Scaled<Fahrenheit>> {
        self.into_state()
    }
    /// Waits for the sensor to settle, then scales to Celsius: an awaited transition.
    #[verb]
    pub async fn settle(self) -> Gauge<Scaled<Celsius>> {
        ready(()).await;
        self.into_state()
    }
    /// Zeroes the count, as the hardware does: awaited.
    #[verb]
    pub async fn zero(&mut self) {
        ready(()).await;
        self.count = 0;
        self.zeroed += 1;
    }
}

/// One block for every unit: each listed instance has it.
#[sut(state)]
impl<U: Unit> Gauge<Scaled<U>> {
    /// Adds `count` raw counts and returns the scaled value.
    #[verb]
    pub fn add(&mut self, count: i64) -> f64 {
        self.count += count;
        U::scale(self.count)
    }
    /// Returns the unit's name.
    #[must_use]
    #[verb]
    pub fn unit(&self) -> &'static str {
        U::NAME
    }
    /// Converts the scaled value back to raw counts.
    #[must_use]
    #[verb]
    pub fn unscale(self) -> Gauge<Raw> {
        self.into_state()
    }
}
