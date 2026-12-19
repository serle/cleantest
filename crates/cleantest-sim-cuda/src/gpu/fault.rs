//! What a scenario arms on a GPU: `world.faults: { gpu0.kernel: { nth: 3, crash: true } }`.

use core::time::Duration;

use cleantest_sim::device::{FaultPoint, duration};
use serde::{Deserialize, Deserializer, de::Error as _};

/// What can happen to a kernel, counted once for each the GPU starts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Launch {
    /// It crashes: `ILLEGAL_ADDRESS` from every call, once the driver has noticed, and no CUDA
    /// again in the process.
    Crash,
    /// It takes this much longer.
    Slow(Duration),
}

impl FaultPoint for Launch {
    const NAME: &'static str = "kernel";
    const OUTCOMES: &'static [&'static str] = &["crash", "slow"];
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
        if key == "slow" {
            return duration::deserialize(value).map(Self::Slow);
        }
        if bool::deserialize(value)? {
            return Ok(Self::Crash);
        }
        Err(D::Error::custom(format!("write `{key}: true`, or leave the fault out")))
    }
}

/// What can happen to a call of the program's function, counted once for each a stream reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Callback {
    /// The library's thread starts it this much later.
    Late(Duration),
}

impl FaultPoint for Callback {
    const NAME: &'static str = "callback";
    const OUTCOMES: &'static [&'static str] = &["late"];
    fn outcome<'de, D: Deserializer<'de>>(_: &str, value: D) -> Result<Self, D::Error> {
        duration::deserialize(value).map(Self::Late)
    }
}
