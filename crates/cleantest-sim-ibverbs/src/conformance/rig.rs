//! The two ports a suite runs between: [`Rig`].

use cleantest_conformance::{RigError, from_yaml};
use serde::Deserialize;

/// The ports a suite runs between, and the card they are said to be.
///
/// The two may be one port: both queue pairs are then on one device, and the traffic turns
/// round inside it.
///
/// ```
/// use cleantest_sim_ibverbs::conformance::Rig;
///
/// let rig = Rig::from_yaml(
///     "
///     a: { device: mlx5_0, gid: 3 }
///     b: { device: mlx5_0, gid: 3 }
///     identity: { vendor: 0x02c9, part: 4127, firmware: 26.38.1002 }
///     ",
/// )?;
/// assert_eq!(rig.a, rig.b);
/// let error = Rig::from_yaml("a: { device: mlx5_0, gib: 3 }").expect_err("no such key");
/// assert!(error.to_string().contains("gib"));
/// # Ok::<(), cleantest_conformance::RigError>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rig {
    /// The side that sends.
    pub a: Port,
    /// The side that is sent to.
    pub b: Port,
    /// What both cards answer to.
    pub identity: Identity,
}

/// One side's port: port 1 of a device, by one of its addresses.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Port {
    /// The device's name, as the library lists it.
    pub device: String,
    /// The index of the GID the port sends from.
    pub gid: u8,
}

/// What a card says it is, checked before the first case: facts measured on one card prove
/// nothing of another.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Identity {
    /// The vendor's IEEE number.
    pub vendor: u32,
    /// The vendor's part number.
    pub part: u32,
    /// The firmware's version, where the rig states one.
    #[serde(default)]
    pub firmware: Option<String>,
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
