//! `cargo xtask prod-graph`: a production build graph holds no test-side cleantest crate, no YAML
//! crate, no TOML reader and no proptest.
//!
//! Production code depends on `cleantest-contract` and the world crates (`worldports`,
//! `worldports-host` and what they bring, `forkserver` and `childsafe` among them), never on the
//! runner; the scenario language's YAML reader belongs to the test side. `cargo tree -e normal -p <crate>` (default features) lists the
//! graph of the sample systems and of the `no_std` fixture, and any crate whose name holds
//! `yaml`, any `toml` crate or `proc-macro-crate` (the macros find the traits crate without
//! reading a manifest, so a production build compiles no TOML reader), `proptest`, or a crate
//! carrying the workspace's prefix other than `cleantest-contract`, the `cleantest-report` it
//! re-exports and its macros (the runner, and `cleantest-sim`, `cleantest-process` and
//! `cleantest-machine`, which only the contract's `sim` feature brings: the simulator in a
//! production build), fails the lane.
//!
//! proptest is heavier still, so the runner pulls it in only behind its `generate` feature: the
//! runner's own default graph holds no proptest, and its graph with `generate`
//! does (which shows the check can see it).
//!
//! A library tested through cleantest may link no cleantest crate at all: `worldonly`, a library
//! on `worldports` and `worldports-host` with cleantest a dev-dependency, is held to a graph with
//! no `cleantest*` crate and no `site_tables`, and to release artefacts with no cleantest symbol
//! and no site table (`world_only`, with its plants under `--plants`).

mod world_only;

use std::{path::Path, process::Command};

use crate::{
    error::{Error, ProdGraphError},
    metadata,
};

/// The workspace's crates a production graph may hold: the contract, the report crate it
/// re-exports, and its macros.
const PRODUCTION: [&str; 3] = ["cleantest-contract", "cleantest-report", "cleantest-macros"];

/// The crates whose production graphs are checked.
const CRATES: [&str; 2] = ["programs", "nostd"];

/// Runs `cargo tree` on each production graph and refuses any YAML crate in it, then checks the
/// world-only fixture's graph and release artefacts.
///
/// # Errors
///
/// Returns [`ProdGraphError`] naming what a graph or an artefact holds, or the error of a command
/// that fails.
pub(crate) fn run(root: &Path, jobs: Option<u32>) -> Result<(), Error> {
    let meta = metadata::load(&root.join("Cargo.toml"))?;
    let prefix = meta.prefix().ok_or(ProdGraphError::NoPrefix)?;
    for c in CRATES {
        let crates = tree(root, c, &[])?;
        let banned = banned_crates(&crates, prefix);
        println!("prod-graph: {c}: {} crates: {}", crates.len(), crates.join(", "));
        if !banned.is_empty() {
            return Err(ProdGraphError::Banned {
                package: c.to_owned(),
                crates: banned.into_iter().map(str::to_owned).collect(),
            }
            .into());
        }
        println!("prod-graph: {c}: no `{prefix}*` crate but {}, no YAML crate, no TOML reader, no proptest", PRODUCTION.join(" and "));
    }
    let off = tree(root, "cleantest", &[])?;
    if let Some(p) = off.iter().find(|c| is_proptest(c)) {
        return Err(ProdGraphError::ProptestByDefault(p.clone()).into());
    }
    println!("prod-graph: cleantest (default features): no proptest");
    let on = tree(root, "cleantest", &["--features", "generate"])?;
    if !on.iter().any(|c| is_proptest(c)) {
        return Err(ProdGraphError::ProptestInvisible.into());
    }
    println!("prod-graph: cleantest --features generate: proptest, as it should");
    world_only::run(root, prefix, jobs)
}

/// Checks the world-only fixture's copy with each planted cost, and fails unless each is refused.
///
/// # Errors
///
/// Returns [`ProdGraphError::PlantsMissed`] naming each plant passed, or the error of a command
/// that fails.
pub(crate) fn plants(root: &Path, jobs: Option<u32>) -> Result<(), Error> {
    let meta = metadata::load(&root.join("Cargo.toml"))?;
    let prefix = meta.prefix().ok_or(ProdGraphError::NoPrefix)?;
    world_only::plants(root, prefix, jobs)
}

/// The crates of `package`'s normal-dependency graph, as `name vX.Y.Z`.
fn tree(root: &Path, package: &str, extra: &[&str]) -> Result<Vec<String>, Error> {
    let mut args = vec!["tree", "-e", "normal", "-p", package, "--prefix", "none", "--format", "{p}"];
    args.extend(extra);
    println!("xtask prod-graph: cargo {}", args.join(" "));
    let out = Command::new("cargo")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|source| Error::Spawn { program: "cargo", source })?;
    if !out.status.success() {
        return Err(Error::LaneFailed {
            lane: "prod-graph",
            status: out.status,
        });
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut crates: Vec<String> = text.lines().map(|l| l.trim_end_matches(" (*)").to_owned()).collect();
    crates.sort_unstable();
    crates.dedup();
    Ok(crates)
}

/// Returns the crates of a graph a production build must not hold: one carrying `prefix` other
/// than the contract and its macros, a name with `yaml` in it, a TOML reader (`toml*`, or
/// `proc-macro-crate`, which brings one), or proptest.
pub(crate) fn banned_crates<'c>(crates: &'c [String], prefix: &str) -> Vec<&'c str> {
    let test_side = |n: &str| (n == prefix || n.starts_with(&format!("{prefix}-"))) && !PRODUCTION.contains(&n);
    crates
        .iter()
        .map(String::as_str)
        .filter(|c| {
            c.split_whitespace()
                .next()
                .is_some_and(|n| test_side(n) || n.contains("yaml") || n.starts_with("toml") || n == "proc-macro-crate")
                || is_proptest(c)
        })
        .collect()
}

fn is_proptest(c: &str) -> bool {
    c.split_whitespace().next() == Some("proptest")
}

#[cfg(test)]
mod tests;
