//! What NVML's side of a GPU's entry is: [`Management`], its [`Keys`] and its fault point.

use cleantest_sim::{
    device::{Bar1Charge, Declared, Engine, FaultPoint, Outbox, PointRow, Turn},
    provider::KeysError,
};
use serde::{Deserialize, Deserializer, de::Error as _};
use std::sync::Arc;

/// NVML's own keys in a GPU's entry.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Keys {
    /// What the driver and other processes have mapped of BAR1, in bytes.
    others_bar1: Option<u64>,
}

/// What can happen to the GPU, counted once for each question NVML is asked about it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Nvml {
    /// It falls off the bus: this question and every later one is answered `GPU_IS_LOST`.
    Lost,
}

impl FaultPoint for Nvml {
    const NAME: &'static str = "nvml";
    const OUTCOMES: &'static [&'static str] = &["lost"];
    fn outcome<'de, D: Deserializer<'de>>(key: &str, value: D) -> Result<Self, D::Error> {
        if bool::deserialize(value)? {
            return Ok(Self::Lost);
        }
        Err(D::Error::custom(format!("write `{key}: true`, or leave the fault out")))
    }
}

/// A GPU as NVML has it. What it answers of the GPU is in the world's account, which every
/// simulated library of the GPU shares.
#[derive(Debug)]
pub struct Management {
    uuid: String,
    others: Option<u64>,
    /// What others have mapped of its BAR1, from the first start of NVML in any process on.
    mapped: Option<Arc<Bar1Charge>>,
}

impl Management {
    /// The GPU's UUID, as NVML writes it.
    #[must_use]
    pub fn uuid(&self) -> &str {
        &self.uuid
    }
    /// Whether the account of its BAR1 has what others mapped of it, from this process's start or
    /// another's: the machine has it once.
    pub(crate) fn is_charged(&mut self, out: &mut Outbox<'_, Self>) -> bool {
        if self.mapped.is_none() {
            self.mapped = out.elsewhere(|gpu| gpu.mapped.clone()).into_iter().flatten().next();
        }
        self.mapped.is_some()
    }
    pub(crate) fn charge(&mut self, mapped: Bar1Charge) {
        self.mapped = Some(Arc::new(mapped));
    }
    /// What others have mapped of its BAR1 of `size` bytes.
    pub(crate) fn others(&self, size: u64) -> u64 {
        self.others.unwrap_or(size / 100).min(size)
    }
}

impl Engine for Management {
    const KIND: &'static str = "gpu";
    const DRIVERS: &'static [&'static str] = &["nvidia"];
    const POINTS: &'static [PointRow] = &[Nvml::ROW];
    /// It holds what its entry says and nothing a process did.
    const EACH_PROCESS: bool = true;
    type Keys = Keys;
    type Work = ();

    fn plug(card: &Declared, keys: Keys, _: &mut Outbox<'_, Self>) -> Result<Self, KeysError> {
        let uuid = card.gpu.clone().ok_or_else(|| KeysError::new("uuid", "the entry is of no GPU"))?;
        Ok(Self {
            uuid,
            others: keys.others_bar1,
            mapped: None,
        })
    }
    /// NVML only reads, and only when asked.
    fn look(&mut self, _: &Turn<'_>, _: &mut Outbox<'_, Self>) {}
    fn run(&mut self, (): (), _: &mut Outbox<'_, Self>) {}
}
