//! What a scenario arms on a drive: `world.faults: { nvme0.io: { nth: 3, lose: true } }`.

use core::time::Duration;

use cleantest_sim::device::{FaultPoint, duration};
use devlib_spdk::abi::{spdk_nvme_generic_command_status_code as generic, spdk_nvme_status_code_type as kind};
use serde::{Deserialize, Deserializer, de::Error as _};

/// How a command ended, as the drive writes it: a status type, and a code of that type. Both 0 is
/// success.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    /// The status type: 0 generic, 1 the command's own, 2 the medium's, 3 the path's.
    pub sct: u8,
    /// The status code.
    pub sc: u8,
}

impl Status {
    pub(crate) const DONE: Self = Self { sct: 0, sc: 0 };
    /// The driver could not hand over a command that had waited.
    pub(crate) const INTERNAL: Self = Self { sct: 0, sc: 0x06 };
    pub(crate) const OUT_OF_RANGE: Self = Self::generic(generic::LBA_OUT_OF_RANGE);
    pub(crate) const INVALID_FIELD: Self = Self::generic(generic::INVALID_FIELD);
    pub(crate) const INVALID_OPCODE: Self = Self { sct: 0, sc: 0x01 };
    /// A queue identifier that is no queue's.
    pub(crate) const NO_SUCH_QUEUE: Self = Self { sct: 1, sc: 0x01 };
    /// A completion queue deleted before its submission queue.
    pub(crate) const QUEUE_IN_USE: Self = Self { sct: 1, sc: 0x0c };
    pub(crate) const ABORTED: Self = Self::generic(generic::ABORTED_BY_REQUEST);
    pub(crate) const QUEUE_GONE: Self = Self::generic(generic::ABORTED_SQ_DELETION);

    const fn generic(code: generic) -> Self {
        assert!(kind::GENERIC.0 == 0 && code.0 <= 0xff, "a generic code is a byte");
        #[expect(clippy::cast_possible_truncation, reason = "checked above, when it is compiled")]
        Self { sct: 0, sc: code.0 as u8 }
    }
    /// The completion's status field, its phase bit clear.
    pub(crate) const fn bits(self, do_not_retry: bool) -> u16 {
        (self.sc as u16) << 1 | (self.sct as u16 & 7) << 9 | (do_not_retry as u16) << 15
    }
}

/// What can happen to a command that reaches the drive, counted once for each read, write and
/// flush.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Io {
    /// The drive does nothing, and answers with this status.
    Fail(Status),
    /// It is answered this much later.
    Delay(Duration),
    /// The drive does it, and its answer never comes.
    Lose,
    /// The drive is gone, with everything it had not answered: pulled out, or its machine dead.
    Remove,
}

impl FaultPoint for Io {
    const NAME: &'static str = "io";
    const OUTCOMES: &'static [&'static str] = &["status", "delay", "lose", "remove"];
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
        match key {
            "status" => Status::deserialize(value).map(Self::Fail),
            "delay" => duration::deserialize(value).map(Self::Delay),
            "remove" => flag(key, value, Self::Remove),
            _ => flag(key, value, Self::Lose),
        }
    }
}

/// What can happen to an admin command that a program sends as written.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdminFault {
    /// The drive does nothing, and answers with this status.
    Fail(Status),
    /// It does nothing and answers nothing.
    Lose,
}

impl FaultPoint for AdminFault {
    const NAME: &'static str = "admin";
    const OUTCOMES: &'static [&'static str] = &["status", "lose"];
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
        if key == "status" {
            Status::deserialize(value).map(Self::Fail)
        } else {
            flag(key, value, Self::Lose)
        }
    }
}

/// What can happen to a controller's reset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reset {
    /// The controller does not come back, and goes on with the commands it had.
    Stuck,
}

impl FaultPoint for Reset {
    const NAME: &'static str = "reset";
    const OUTCOMES: &'static [&'static str] = &["stuck"];
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
        flag(key, value, Self::Stuck)
    }
}

/// An outcome that carries nothing is written `lose: true`.
fn flag<'de, D: Deserializer<'de>, T>(key: &str, value: D, outcome: T) -> Result<T, D::Error> {
    if bool::deserialize(value)? {
        return Ok(outcome);
    }
    Err(D::Error::custom(format!("write `{key}: true`, or leave the fault out")))
}
