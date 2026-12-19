//! The command line: `[-j N] [--manifest-path <Cargo.toml>] <lane> [--write]`.

use std::path::{Path, PathBuf};

use crate::{catalogue, error::Error, readme_sync, world_lint};

const USAGE: &str = "cargo xtask [-j N] [--manifest-path <Cargo.toml>] <lane>\n\
    lanes: ci, fmt, clippy, hack, layercheck, fixture-lints, file-length, device-names, private-paths [--plants], deny, msrv, nextest, static, doc, miri, loom, semver-checks, zerocost [--plants], public-api [--write],\n\
    readme-sync [--readme FILE], must-fail, ceremony, goldens, bless goldens, prod-graph [--plants], regressions,\n\
    world-lint [--plants] [--regen] [--universe] [--config FILE],\n\
    catalogue [--check | add <call>], catalogue-regen";

/// A lane that runs one cargo command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CargoLane {
    Fmt,
    Clippy,
    Hack,
    Deny,
    Msrv,
    Nextest,
    /// The runner's isolated tests in static builds, PIE and not: `cleantest`'s constructor must
    /// start the fork server where no shared object exists (their binary holds no other
    /// constructor), and the `coexist` fixture's one server for both constructors. A dynamic PIE
    /// build runs in `nextest`; a dynamic non-PIE build runs in no lane.
    Static,
    Doc,
    /// Miri over the unsafe code: `cleantest-contract`' unit tests and the contract suite.
    Miri,
    /// The loom models of the world's seqlocks pass, and each fails with any one fence dropped.
    Loom,
    /// `cargo semver-checks` over the surface crates against `main`; outside `ci`.
    SemverChecks,
}

impl CargoLane {
    /// Returns the lane's name as typed on the command line.
    pub(crate) const fn name(self) -> &'static str {
        match self {
            Self::Fmt => "fmt",
            Self::Clippy => "clippy",
            Self::Hack => "hack",
            Self::Deny => "deny",
            Self::Msrv => "msrv",
            Self::Nextest => "nextest",
            Self::Static => "static",
            Self::Doc => "doc",
            Self::Miri => "miri",
            Self::Loom => "loom",
            Self::SemverChecks => "semver-checks",
        }
    }
}

/// The lane to run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Lane {
    Ci,
    Layercheck,
    FileLength,
    DeviceNames,
    PrivatePaths { plants: bool },
    Zerocost { plants: bool },
    PublicApi { write: bool },
    Cargo(CargoLane),
    ReadmeSync(readme_sync::Options),
    MustFail,
    Ceremony,
    Goldens { bless: bool },
    ProdGraph { plants: bool },
    FixtureLints,
    Regressions,
    Catalogue(catalogue::Mode),
    WorldLint(world_lint::Options),
}

/// The parsed command line.
#[derive(Debug)]
pub(crate) struct Args {
    pub(crate) lane: Lane,
    pub(crate) jobs: Option<u32>,
    pub(crate) manifest_path: PathBuf,
}

impl Args {
    /// Parses the arguments after the program name.
    pub(crate) fn parse(args: impl IntoIterator<Item = String>) -> Result<Self, Error> {
        let mut args = args.into_iter();
        let mut lane = None;
        let mut jobs = None;
        let mut write = false;
        let mut plants = false;
        let mut readme = None;
        let mut manifest_path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../Cargo.toml");
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "-j" | "--jobs" => {
                    let n = args.next().ok_or_else(|| usage("-j needs a number"))?;
                    jobs = Some(n.parse().map_err(|_| usage("-j needs a number"))?);
                }
                "--manifest-path" => manifest_path = args.next().ok_or_else(|| usage("--manifest-path needs a path"))?.into(),
                "--write" => write = true,
                "--readme" => readme = Some(PathBuf::from(args.next().ok_or_else(|| usage("--readme needs a file"))?)),
                "--plants" => plants = true,
                "-h" | "--help" => return Err(usage("")),
                "--regen" if matches!(lane, Some(Lane::WorldLint(_))) => {
                    if let Some(Lane::WorldLint(o)) = &mut lane {
                        o.regen = true;
                    }
                }
                "--universe" if matches!(lane, Some(Lane::WorldLint(_))) => {
                    if let Some(Lane::WorldLint(o)) = &mut lane {
                        o.universe = true;
                    }
                }
                "--config" if matches!(lane, Some(Lane::WorldLint(_))) => {
                    let file = args.next().ok_or_else(|| usage("--config needs a file"))?;
                    if let Some(Lane::WorldLint(o)) = &mut lane {
                        o.config = Some(file.into());
                    }
                }
                "--check" if matches!(lane, Some(Lane::Catalogue(_))) => lane = Some(Lane::Catalogue(catalogue::Mode::Check)),
                "add" if matches!(lane, Some(Lane::Catalogue(_))) => {
                    let call = args.next().ok_or_else(|| usage("catalogue add needs a call (`munmap`, `F_OFD_GETLK.2const`)"))?;
                    lane = Some(Lane::Catalogue(catalogue::Mode::Add(call)));
                }
                "bless" if lane.is_none() => match args.next().as_deref() {
                    Some("goldens") => lane = Some(Lane::Goldens { bless: true }),
                    _ => return Err(usage("bless takes what it blesses: `bless goldens`")),
                },
                name if lane.is_none() => lane = Some(lane_named(name)?),
                other => return Err(usage(&format!("unexpected argument `{other}`"))),
            }
        }
        let lane = match lane.ok_or_else(|| usage("no lane given"))? {
            Lane::PublicApi { .. } => Lane::PublicApi { write },
            _ if write => return Err(usage("--write applies to public-api only")),
            Lane::ReadmeSync(_) if !plants => Lane::ReadmeSync(readme_sync::Options { readme }),
            _ if readme.is_some() => return Err(usage("--readme applies to readme-sync only")),
            Lane::WorldLint(o) => Lane::WorldLint(world_lint::Options { plants, ..o }),
            Lane::Zerocost { .. } => Lane::Zerocost { plants },
            Lane::ProdGraph { .. } => Lane::ProdGraph { plants },
            Lane::PrivatePaths { .. } => Lane::PrivatePaths { plants },
            _ if plants => return Err(usage("--plants applies to world-lint, zerocost, prod-graph and private-paths only")),
            lane => lane,
        };
        Ok(Self { lane, jobs, manifest_path })
    }

    /// Returns the workspace root: the directory of the root manifest.
    pub(crate) fn root(&self) -> &Path {
        self.manifest_path.parent().unwrap_or_else(|| Path::new("."))
    }
}

fn lane_named(name: &str) -> Result<Lane, Error> {
    Ok(match name {
        "ci" => Lane::Ci,
        "layercheck" => Lane::Layercheck,
        "file-length" => Lane::FileLength,
        "device-names" => Lane::DeviceNames,
        "private-paths" => Lane::PrivatePaths { plants: false },
        "zerocost" => Lane::Zerocost { plants: false },
        "public-api" => Lane::PublicApi { write: false },
        "readme-sync" => Lane::ReadmeSync(readme_sync::Options::default()),
        "must-fail" => Lane::MustFail,
        "ceremony" => Lane::Ceremony,
        "goldens" => Lane::Goldens { bless: false },
        "prod-graph" => Lane::ProdGraph { plants: false },
        "fixture-lints" => Lane::FixtureLints,
        "regressions" => Lane::Regressions,
        "world-lint" => Lane::WorldLint(world_lint::Options::default()),
        "catalogue" => Lane::Catalogue(catalogue::Mode::Write),
        "catalogue-regen" => Lane::Catalogue(catalogue::Mode::Check),
        "fmt" => Lane::Cargo(CargoLane::Fmt),
        "clippy" => Lane::Cargo(CargoLane::Clippy),
        "hack" => Lane::Cargo(CargoLane::Hack),
        "deny" => Lane::Cargo(CargoLane::Deny),
        "msrv" => Lane::Cargo(CargoLane::Msrv),
        "nextest" => Lane::Cargo(CargoLane::Nextest),
        "static" => Lane::Cargo(CargoLane::Static),
        "doc" => Lane::Cargo(CargoLane::Doc),
        "miri" => Lane::Cargo(CargoLane::Miri),
        "loom" => Lane::Cargo(CargoLane::Loom),
        "semver-checks" => Lane::Cargo(CargoLane::SemverChecks),
        other => return Err(usage(&format!("unknown lane `{other}`"))),
    })
}

fn usage(why: &str) -> Error {
    Error::Usage(if why.is_empty() { USAGE.to_owned() } else { format!("{why}\n{USAGE}") })
}
