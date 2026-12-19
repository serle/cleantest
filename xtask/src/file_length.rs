//! `cargo xtask file-length`: no Rust source in the workspace exceeds [`LIMIT`] lines.

use std::{
    fs,
    path::{Path, PathBuf},
};

use crate::error::Error;

/// The most lines a Rust source file may have.
pub(crate) const LIMIT: usize = 750;

/// The folders under the root whose sources are checked.
const FOLDERS: [&str; 3] = ["crates", "tests", "xtask"];

/// Checks every `.rs` file under the root's source folders.
pub(crate) fn run(root: &Path) -> Result<(), Error> {
    let mut files = Vec::new();
    for folder in FOLDERS {
        let dir = root.join(folder);
        if dir.is_dir() {
            collect(&dir, &mut files)?;
        }
    }
    let mut offenders = Vec::new();
    for file in &files {
        let text = fs::read_to_string(file).map_err(Error::io(file))?;
        let lines = text.lines().count();
        if lines > LIMIT {
            offenders.push((file.strip_prefix(root).unwrap_or(file).to_owned(), lines));
        }
    }
    for (file, lines) in &offenders {
        println!("file-length: {} has {lines} lines (limit {LIMIT})", file.display());
    }
    if offenders.is_empty() {
        println!("file-length: {} files, none over {LIMIT} lines", files.len());
        Ok(())
    } else {
        Err(Error::TooLong(offenders.len()))
    }
}

/// Collects the `.rs` files under `dir`, skipping build output and hidden folders.
fn collect(dir: &Path, files: &mut Vec<PathBuf>) -> Result<(), Error> {
    for entry in fs::read_dir(dir).map_err(Error::io(dir))? {
        let path = entry.map_err(Error::io(dir))?.path();
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
        if path.is_dir() {
            if name != "target" && !name.starts_with('.') {
                collect(&path, files)?;
            }
        } else if path.extension().is_some_and(|e| e == "rs") {
            files.push(path);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
