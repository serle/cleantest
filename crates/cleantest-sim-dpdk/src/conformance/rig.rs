//! The port a suite judges and what is at the other end of its cable: [`Rig`] and [`Wire`].

use core::time::Duration;

use cleantest_conformance::{RigError, from_yaml};
use serde::Deserialize;

/// The port a suite judges.
///
/// ```
/// use cleantest_sim_dpdk::conformance::Rig;
///
/// let rig = Rig::from_yaml(
///     "
///     port: 0000:01:00.0
///     driver: mlx5_pci
///     far: 0000:01:00.1
///     ",
/// )?;
/// assert_eq!(rig.far.as_deref(), Some("0000:01:00.1"));
/// let error = Rig::from_yaml("{ port: 0000:01:00.0, drivr: mlx5_pci }").expect_err("no such key");
/// assert!(error.to_string().contains("drivr"));
/// # Ok::<(), cleantest_conformance::RigError>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rig {
    /// The port's PCI address, as DPDK names it.
    pub port: String,
    /// The driver it must have: facts measured of one driver prove nothing of another.
    pub driver: String,
    /// The port at the other end of the cable, where this process drives it too. Without it the
    /// other end is a [`Wire`].
    #[serde(default)]
    pub far: Option<String>,
    /// What follows the port's address in DPDK's `-a`: a driver's own options.
    #[serde(default)]
    pub options: Option<String>,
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

/// The other end of the cable, driven by something other than this process's DPDK: a kernel's
/// interface in another process, say.
pub trait Wire {
    /// Sends `frame`, whole from its Ethernet header on.
    fn send(&mut self, frame: &[u8]);
    /// The next frame that came off the cable, waited for up to `within`.
    fn next(&mut self, within: Duration) -> Option<Vec<u8>>;
}
