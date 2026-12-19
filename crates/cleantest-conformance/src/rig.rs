//! A suite's rig read from YAML: [`from_yaml`]. What a rig holds is each family's own.

use serde::de::DeserializeOwned;

/// A rig that could not be read; the message names the key and the line.
#[derive(Debug, thiserror::Error)]
#[error("the rig could not be read: {source}")]
pub struct RigError {
    #[from]
    source: serde_yaml_ng::Error,
}

/// Reads a family's rig.
///
/// # Errors
///
/// YAML that does not parse, or does not have the rig's shape.
pub fn from_yaml<R: DeserializeOwned>(text: &str) -> Result<R, RigError> {
    Ok(serde_yaml_ng::from_str(text)?)
}
