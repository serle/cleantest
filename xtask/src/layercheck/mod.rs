//! `cargo xtask layercheck`: every workspace edge points down a tier, every test-only package sits
//! in `tests/` where its role puts it and never ships, no dependency comes from git, and each
//! pinned crate (`rules::pinned`, derived from the requirements) resolves from a registry at one
//! exact release.
//!
//! The tiers are listed, bottom first, in the root manifest's `[workspace.metadata.cleantest]`,
//! and each crate states its tier and role in `[package.metadata.cleantest]`. So:
//! - `cleantest-contract`, which production links, never depends on `cleantest`, the runner above
//!   it;
//! - `cleantest-machine` and `cleantest-macros` depend on no crate of the workspace (`leaf`);
//! - nothing that ships depends on a package under `tests/`.

mod rules;

use std::path::Path;

use crate::{error::Error, metadata};
pub(crate) use rules::is_family;

/// Checks the workspace whose root manifest is `manifest_path`.
pub(crate) fn run(manifest_path: &Path) -> Result<(), Error> {
    let meta = metadata::load(manifest_path)?;
    let releases = metadata::releases(manifest_path)?;
    let (violations, edges) = rules::check(&meta, &releases);
    for violation in &violations {
        println!("layercheck: refused: {violation}");
    }
    if violations.is_empty() {
        let pinned: Vec<String> = rules::pinned(&meta, &releases).into_iter().collect();
        println!(
            "layercheck: {} crates, {edges} workspace edges, all downward; pinned from a registry at one exact release: {}",
            meta.packages.len(),
            pinned.join(", ")
        );
        Ok(())
    } else {
        Err(Error::Layering(violations.len()))
    }
}

#[cfg(test)]
mod tests;
