//! File helpers the lanes share: a data file read as YAML, and a fixture's tree copied.

use std::{fs, path::Path};

use serde::de::DeserializeOwned;

use crate::error::Error;

/// Copies the tree at `from` to `to`, every entry, creating `to` and its directories.
///
/// # Errors
///
/// Returns [`Error::Io`] naming the path that could not be read, made or copied.
pub(crate) fn copy_dir(from: &Path, to: &Path) -> Result<(), Error> {
    fs::create_dir_all(to).map_err(Error::io(to))?;
    for entry in fs::read_dir(from).map_err(Error::io(from))? {
        let path = entry.map_err(Error::io(from))?.path();
        let dest = to.join(path.file_name().unwrap_or_default());
        if path.is_dir() {
            copy_dir(&path, &dest)?;
        } else {
            fs::copy(&path, &dest).map_err(Error::io(&path))?;
        }
    }
    Ok(())
}

/// Reads the YAML data file at `path`.
///
/// # Errors
///
/// Returns [`Error::Io`] when the file does not read, and [`Error::Yaml`] when it is not what `T`
/// reads.
pub(crate) fn yaml<T: DeserializeOwned>(path: &Path) -> Result<T, Error> {
    let text = fs::read_to_string(path).map_err(Error::io(path))?;
    serde_yaml_ng::from_str(&text).map_err(Error::yaml(path))
}
