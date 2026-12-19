//! `cargo xtask public-api`: each surface and macros crate's public API is its committed
//! snapshot, `crates/<crate>/public-api.txt` (all features, `-sss`); a
//! difference is a reviewed change, written with `--write`.

use std::{fs, io, path::Path, process::Command};

use crate::{error::Error, metadata};

/// Compares (or, with `write`, rewrites) the snapshot of every surface and macros crate.
pub(crate) fn run(manifest_path: &Path, write: bool) -> Result<(), Error> {
    let meta = metadata::load(manifest_path)?;
    let mut stale = Vec::new();
    for p in &meta.packages {
        if !p.placement().is_some_and(|pl| pl.role == "surface" || pl.role == "macros") {
            continue;
        }
        let out = Command::new("cargo")
            .args(["public-api", "--package", &p.name, "--all-features", "-sss"])
            .current_dir(&meta.workspace_root)
            .output()
            .map_err(|source| Error::Spawn { program: "cargo", source })?;
        if !out.status.success() {
            println!("{}", String::from_utf8_lossy(&out.stderr));
            return Err(Error::LaneFailed {
                lane: "public-api",
                status: out.status,
            });
        }
        let api = String::from_utf8_lossy(&out.stdout).into_owned();
        let snapshot = p.manifest_path.with_file_name("public-api.txt");
        // A crate with no snapshot yet differs from it; any other read failure fails the lane.
        let current = match fs::read_to_string(&snapshot) {
            Ok(text) => text,
            Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(Error::io(&snapshot)(e)),
        };
        if current == api {
            println!("public-api: {}: {} items, as the snapshot", p.name, api.lines().count());
        } else if write {
            fs::write(&snapshot, &api).map_err(Error::io(&snapshot))?;
            println!("public-api: {}: wrote {} items", p.name, api.lines().count());
        } else {
            println!("public-api: {}: differs from {} (`cargo xtask public-api --write` after review)", p.name, snapshot.display());
            stale.push(p.name.clone());
        }
    }
    if stale.is_empty() { Ok(()) } else { Err(Error::PublicApi(stale)) }
}
