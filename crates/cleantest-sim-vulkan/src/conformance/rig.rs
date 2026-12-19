//! The card a suite runs on: [`Rig`].

use cleantest_conformance::{RigError, from_yaml};
use serde::Deserialize;

/// The GPU a suite runs on, and what it is said to be.
///
/// ```
/// use cleantest_sim_vulkan::conformance::Rig;
///
/// let rig = Rig::from_yaml("{ device: 0, name: NVIDIA RTX A1000, driver: 580.196.07 }")?;
/// assert_eq!(rig.device, 0);
/// let error = Rig::from_yaml("{ device: 0, names: NVIDIA RTX A1000 }").expect_err("no such key");
/// assert!(error.to_string().contains("names"));
/// # Ok::<(), cleantest_conformance::RigError>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rig {
    /// The device's number, as the loader lists them.
    pub device: u32,
    /// The name it answers. What was measured on one card proves nothing of another.
    pub name: String,
    /// The driver's version, as NVIDIA writes it: `580.196.07`.
    pub driver: String,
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
