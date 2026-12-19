//! What a scenario arms on a card: `world.faults: { mlx5_0.wc: { nth: 3, ends: RETRY_EXC_ERR } }`.

use core::time::Duration;

use cleantest_sim::device::{FaultPoint, duration};
use devlib_ibverbs::abi::ibv_wc_status;
use serde::{Deserialize, Deserializer, de::Error as _};

/// What can happen to the end of a send request, counted once for each the card ends.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Wc {
    /// Its completion never comes, and the pair goes on.
    Drop,
    /// It ends this much later, and those behind it wait.
    Delay(Duration),
    /// It ends with this status, and the pair with it.
    Ends(ibv_wc_status),
}

/// The statuses a fault may end a request with, as the header names them.
const ENDS: [(&str, ibv_wc_status); 10] = [
    ("LOC_LEN_ERR", ibv_wc_status::LOC_LEN_ERR),
    ("LOC_QP_OP_ERR", ibv_wc_status::LOC_QP_OP_ERR),
    ("LOC_PROT_ERR", ibv_wc_status::LOC_PROT_ERR),
    ("REM_INV_REQ_ERR", ibv_wc_status::REM_INV_REQ_ERR),
    ("REM_ACCESS_ERR", ibv_wc_status::REM_ACCESS_ERR),
    ("REM_OP_ERR", ibv_wc_status::REM_OP_ERR),
    ("RETRY_EXC_ERR", ibv_wc_status::RETRY_EXC_ERR),
    ("RNR_RETRY_EXC_ERR", ibv_wc_status::RNR_RETRY_EXC_ERR),
    ("FATAL_ERR", ibv_wc_status::FATAL_ERR),
    ("GENERAL_ERR", ibv_wc_status::GENERAL_ERR),
];

impl FaultPoint for Wc {
    const NAME: &'static str = "wc";
    const OUTCOMES: &'static [&'static str] = &["drop", "delay", "ends"];
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
        match key {
            "delay" => duration::deserialize(value).map(Self::Delay),
            "ends" => {
                let named = String::deserialize(value)?;
                let status = ENDS.iter().find(|(name, _)| *name == named).map(|(_, status)| *status);
                status.map(Self::Ends).ok_or_else(|| {
                    let known: Vec<&str> = ENDS.iter().map(|(name, _)| *name).collect();
                    D::Error::custom(format!("`{named}` is no status a request ends with; one of {}", known.join(", ")))
                })
            }
            _ => flag(key, value, Self::Drop),
        }
    }
}

/// What can happen to the port, counted once for each request that leaves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Port {
    /// It goes down, and stays down.
    Down,
}

impl FaultPoint for Port {
    const NAME: &'static str = "port";
    const OUTCOMES: &'static [&'static str] = &["down"];
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
        flag(key, value, Self::Down)
    }
}

/// What can happen to the device, counted once for each request that leaves it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Device {
    /// It dies: `DEVICE_FATAL` on every open context, and no completion again.
    Fatal,
}

impl FaultPoint for Device {
    const NAME: &'static str = "device";
    const OUTCOMES: &'static [&'static str] = &["fatal"];
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
        flag(key, value, Self::Fatal)
    }
}

/// An outcome that carries nothing is written `down: true`.
fn flag<'de, D: Deserializer<'de>, T>(key: &str, value: D, outcome: T) -> Result<T, D::Error> {
    if bool::deserialize(value)? {
        return Ok(outcome);
    }
    Err(D::Error::custom(format!("write `{key}: true`, or leave the fault out")))
}
