//! The workspace's CI lanes, run as `cargo xtask [-j N] <lane>`.

#![allow(clippy::print_stdout, clippy::print_stderr, reason = "a command-line tool reports on the terminal")]
#![warn(unreachable_pub, reason = "a binary has no public API: every item is `pub(crate)` or private")]

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest builds on Linux only");

mod args;
mod cargo;
mod catalogue;
mod ceremony;
mod ci;
mod device_names;
mod error;
mod file_length;
mod files;
mod fixture_lints;
mod goldens;
mod layercheck;
mod metadata;
mod must_fail;
mod private_paths;
mod prod_graph;
mod public_api;
mod readme_sync;
mod regressions;
mod world_lint;
mod zerocost;

use std::{env, process::ExitCode};

use crate::{
    args::{Args, Lane},
    cargo::{Cargo, tag_target_dir},
    error::Error,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("xtask: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Error> {
    let args = Args::parse(env::args().skip(1))?;
    let cargo = Cargo::new(args.root(), args.jobs);
    tag_target_dir(args.root())?;
    match args.lane.clone() {
        Lane::Ci => ci::run(&cargo, &args.manifest_path, args.root()),
        Lane::Layercheck => layercheck::run(&args.manifest_path),
        Lane::FileLength => file_length::run(args.root()),
        Lane::DeviceNames => device_names::run(args.root()),
        Lane::PrivatePaths { plants: false } => private_paths::run(args.root()),
        Lane::PrivatePaths { plants: true } => private_paths::plants(args.root()),
        Lane::Zerocost { plants: false } => zerocost::run(args.root(), args.jobs),
        Lane::Zerocost { plants: true } => zerocost::plants(args.root(), args.jobs),
        Lane::PublicApi { write } => public_api::run(&args.manifest_path, write),
        Lane::Cargo(lane) => cargo.lane(lane, &args.manifest_path),
        Lane::ReadmeSync(opts) => readme_sync::run(args.root(), &opts),
        Lane::MustFail => must_fail::run(args.root(), args.jobs),
        Lane::Ceremony => ceremony::run(args.root()),
        Lane::Goldens { bless } => goldens::run(args.root(), bless, args.jobs),
        Lane::ProdGraph { plants: false } => prod_graph::run(args.root(), args.jobs),
        Lane::ProdGraph { plants: true } => prod_graph::plants(args.root(), args.jobs),
        Lane::FixtureLints => fixture_lints::run(&args.manifest_path, args.jobs),
        Lane::Regressions => regressions::run(args.root(), args.jobs),
        Lane::Catalogue(mode) => catalogue::run(args.root(), &mode),
        Lane::WorldLint(opts) => world_lint::run(args.root(), &opts, args.jobs),
    }
}
