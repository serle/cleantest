//! What a suite runs over: [`Rig`].

use cleantest_conformance::{RigError, from_yaml};
use serde::Deserialize;

/// How the suite starts the env layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Start {
    /// By itself, on ordinary pages and with no PCI bus: no device is touched, and nothing is
    /// asked of the machine.
    Alone,
    /// By itself, on huge pages and with the PCI bus.
    Pci,
    /// Over DPDK's environment, started first by the suite on huge pages with the PCI bus.
    OverDpdk,
}

/// The controller the suite attaches, and what it must find there.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Controller {
    /// Its transport id, in SPDK's words: `trtype:PCIe traddr:0000:41:00.0`.
    pub at: String,
    /// Its name for what is brought about on it.
    #[serde(default)]
    pub name: String,
    /// Its serial number.
    pub serial: String,
    /// The size of its namespace's blocks, in bytes.
    pub block_size: u32,
    /// How many blocks the namespace has.
    pub blocks: u64,
    /// Whether the suite may write to it. Else it sends reads alone, and no flush.
    #[serde(default)]
    pub may_write: bool,
}

/// What a suite runs over.
///
/// ```
/// use cleantest_sim_spdk::conformance::{Rig, Start};
///
/// let rig = Rig::from_yaml("{ start: pci, drive: 0000:41:00.0 }")?;
/// assert_eq!(rig.start, Start::Pci);
/// let error = Rig::from_yaml("{ start: pci, drve: 0000:41:00.0 }").expect_err("no such key");
/// assert!(error.to_string().contains("drve"));
/// # Ok::<(), cleantest_conformance::RigError>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rig {
    /// How the env layer starts.
    pub start: Start,
    /// The one PCI address the environment may touch. The PCI bus is looked at only with it.
    #[serde(default)]
    pub drive: Option<String>,
    /// A network port behind VFIO that the suite's DPDK takes beside the drive, for the cases in
    /// which the two libraries share memory: its PCI address, and behind commas what options its
    /// driver wants. Only for a start over DPDK.
    #[serde(default)]
    pub port: Option<String>,
    /// The controller the cases of drives run on; without one they are not run.
    #[serde(default)]
    pub controller: Option<Controller>,
}

impl Controller {
    /// Reads a controller from YAML, in the shape of this type.
    ///
    /// # Errors
    ///
    /// As [`Rig::from_yaml`].
    pub fn from_yaml(text: &str) -> Result<Self, RigError> {
        from_yaml(text)
    }
}

impl Rig {
    /// Reads a rig from YAML, in the shape of this type.
    ///
    /// # Errors
    ///
    /// YAML that does not parse, or a key this type does not have; the message names it.
    pub fn from_yaml(text: &str) -> Result<Self, RigError> {
        from_yaml(text)
    }
}
