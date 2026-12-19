//! `cargo xtask ci`: the every-PR lanes in order, cheapest first, stopping at the first failure.
//! Miri runs late, being the slowest; `semver-checks` is not an every-PR lane and runs alone.

use std::{path::Path, time::Instant};

use crate::{
    args::CargoLane, cargo::Cargo, catalogue, ceremony, device_names, error::Error, file_length, fixture_lints, layercheck, must_fail, private_paths, prod_graph, public_api, readme_sync, regressions,
    world_lint, zerocost,
};

/// Runs every lane `ci` covers, in order, over the workspace at `root`.
///
/// # Errors
///
/// Returns the first lane's error.
pub(crate) fn run(cargo: &Cargo, manifest_path: &Path, root: &Path) -> Result<(), Error> {
    let started = Instant::now();
    cargo.lane(CargoLane::Fmt, manifest_path)?;
    cargo.lane(CargoLane::Clippy, manifest_path)?;
    cargo.lane(CargoLane::Hack, manifest_path)?;
    fixture_lints::run(manifest_path, cargo.jobs())?;
    layercheck::run(manifest_path)?;
    file_length::run(root)?;
    device_names::run(root)?;
    private_paths::run(root)?;
    // The plants are the check's only proof, and read the tracked files once more.
    private_paths::plants(root)?;
    cargo.lane(CargoLane::Deny, manifest_path)?;
    cargo.lane(CargoLane::Msrv, manifest_path)?;
    cargo.lane(CargoLane::Nextest, manifest_path)?;
    cargo.lane(CargoLane::Static, manifest_path)?;
    cargo.lane(CargoLane::Doc, manifest_path)?;
    zerocost::run(root, cargo.jobs())?;
    public_api::run(manifest_path, false)?;
    prod_graph::run(root, cargo.jobs())?;
    // The link check's plants are its only proof, and cost two small release builds.
    prod_graph::plants(root, cargo.jobs())?;
    regressions::run(root, cargo.jobs())?;
    must_fail::run(root, cargo.jobs())?;
    ceremony::run(root)?;
    readme_sync::run(root, &readme_sync::Options::default())?;
    catalogue::run(root, &catalogue::Mode::Check)?;
    world_lint::run(root, &world_lint::Options::default(), cargo.jobs())?;
    // The plants are the doors and dependency checks' only proof, and run in seconds.
    let plants = world_lint::Options {
        plants: true,
        ..world_lint::Options::default()
    };
    world_lint::run(root, &plants, cargo.jobs())?;
    cargo.lane(CargoLane::Loom, manifest_path)?;
    cargo.lane(CargoLane::Miri, manifest_path)?;
    println!("xtask ci: every lane passed in {:.1}s", started.elapsed().as_secs_f64());
    Ok(())
}
