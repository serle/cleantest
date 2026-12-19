//! What a scenario arms on a GPU: `world.faults: { gpu0.submit: { nth: 3, lost: true } }`.

use core::time::Duration;

use cleantest_sim::device::{FaultPoint, duration};
use serde::{Deserialize, Deserializer, de::Error as _};

/// What can happen to a submission, counted once for each the GPU takes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Submission {
    /// The GPU faults when it reaches it: the device is lost, with all its queues had to do.
    Lost,
    /// The queue stands still before it, and the device is lost ten seconds later.
    Hang,
    /// It starts this much later.
    Delay(Duration),
}

impl FaultPoint for Submission {
    const NAME: &'static str = "submit";
    const OUTCOMES: &'static [&'static str] = &["lost", "hang", "delay"];
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
        match key {
            "delay" => duration::deserialize(value).map(Self::Delay),
            "hang" => flag(key, value, Self::Hang),
            _ => flag(key, value, Self::Lost),
        }
    }
}

/// What can happen to an allocation, counted once for each call of `vkAllocateMemory`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Allocation {
    /// The memory is taken: `VK_ERROR_OUT_OF_DEVICE_MEMORY`.
    Full,
}

impl FaultPoint for Allocation {
    const NAME: &'static str = "allocate";
    const OUTCOMES: &'static [&'static str] = &["full"];
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
        flag(key, value, Self::Full)
    }
}

fn flag<'de, T, D: Deserializer<'de>>(key: &str, value: D, is: T) -> Result<T, D::Error> {
    if bool::deserialize(value)? {
        return Ok(is);
    }
    Err(D::Error::custom(format!("write `{key}: true`, or leave the fault out")))
}
