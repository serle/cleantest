//! What a scenario arms on a card: `world.faults: { wire0.rx: { nth: 3, drop: true } }`.

use core::time::Duration;

use cleantest_sim::device::{FaultPoint, duration};
use serde::{Deserialize, Deserializer, de::Error as _};

/// What can happen to a frame that reaches the port, counted once for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rx {
    /// It is lost, and nothing counts it.
    Drop,
    /// It comes this much later, and those behind it wait.
    Delay(Duration),
    /// Its checksum is wrong: the port throws it away and counts an error.
    Damage,
}

impl FaultPoint for Rx {
    const NAME: &'static str = "rx";
    const OUTCOMES: &'static [&'static str] = &["drop", "delay", "damage"];
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
        match key {
            "delay" => duration::deserialize(value).map(Self::Delay),
            "damage" => flag(key, value, Self::Damage),
            _ => flag(key, value, Self::Drop),
        }
    }
}

/// What can happen to a frame as it leaves the port, counted once for each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tx {
    /// It is sent, as the port tells it, and reaches nobody.
    Drop,
    /// It leaves this much later, and those behind it wait: their packets stay in use.
    Delay(Duration),
}

impl FaultPoint for Tx {
    const NAME: &'static str = "tx";
    const OUTCOMES: &'static [&'static str] = &["drop", "delay"];
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
        match key {
            "delay" => duration::deserialize(value).map(Self::Delay),
            _ => flag(key, value, Self::Drop),
        }
    }
}

/// What can happen to the link, counted once for each frame that leaves the port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// It goes down, and stays down.
    Down,
}

impl FaultPoint for Link {
    const NAME: &'static str = "link";
    const OUTCOMES: &'static [&'static str] = &["down"];
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
        flag(key, value, Self::Down)
    }
}

/// An outcome that carries nothing is written `drop: true`.
fn flag<'de, D: Deserializer<'de>, T>(key: &str, value: D, outcome: T) -> Result<T, D::Error> {
    if bool::deserialize(value)? {
        return Ok(outcome);
    }
    Err(D::Error::custom(format!("write `{key}: true`, or leave the fault out")))
}
