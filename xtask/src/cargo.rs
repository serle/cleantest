//! The lanes that run cargo commands: formatting, lints, feature combinations, licences, the
//! MSRV, tests (with default and with all features), the isolated tests in static builds, doc
//! tests, Miri and semver checks.

use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::{Duration, Instant},
};

use crate::{args::CargoLane, error::Error, metadata};

/// The longest one Miri command may run before the lane stops it and fails: Miri interprets
/// every instruction, so a hang would otherwise hold `ci` forever.
const MIRI_LIMIT: Duration = Duration::from_secs(45 * 60);

/// The mutants the loom models must catch, each built by `--cfg cleantest_mutant="<mutant>"`: a
/// fence of the shared seqlock dropped, the reader's second look at which copy is published, or
/// a gate's post that does not wake its sleeper.
const MUTANTS: [&str; 6] = [
    "seqlock_reader_fence",
    "seqlock_writer_fence",
    "seqlock_active_again",
    "gate_no_wake",
    "commit_no_wait",
    "commit_no_fence",
];

/// Returns `manifest` with each dependency path that leaves the workspace (`path = "../..`)
/// written from `root`: a lane that builds a copy of a manifest somewhere else keeps the
/// workspace's sibling checkouts.
pub(crate) fn rooted_paths(manifest: &str, root: &Path) -> String {
    manifest.replace(r#"path = "../"#, &format!(r#"path = "{}/../"#, root.display()))
}

/// The revision `semver-checks` compares the surface crates against.
const SEMVER_BASELINE: &str = "main";

/// Returns the target directory: `CARGO_TARGET_DIR` when set, else `<root>/target`. A lane's
/// own builds go under it, so a run that moves the target leaves nothing in the repository.
pub(crate) fn target_dir(root: &Path) -> PathBuf {
    env::var_os("CARGO_TARGET_DIR").map_or_else(|| root.join("target"), PathBuf::from)
}

/// cargo's cache-directory tag, which cargo writes only into a target directory it creates.
const CACHEDIR_TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55\n# This file is a cache directory tag created by cargo.\n";

/// Writes cargo's `CACHEDIR.TAG` into an existing target directory that lacks one. Tests find
/// the target directory by the tag (the nearest ancestor of their binary holding it), and cargo
/// writes it only into a directory it made, so a `CARGO_TARGET_DIR` made beforehand would leave
/// them reading the wrong directory.
///
/// # Errors
///
/// The tag cannot be written.
pub(crate) fn tag_target_dir(root: &Path) -> Result<(), Error> {
    let dir = target_dir(root);
    let tag = dir.join("CACHEDIR.TAG");
    if dir.is_dir() && !tag.exists() {
        fs::write(&tag, CACHEDIR_TAG).map_err(Error::io(&tag))?;
    }
    Ok(())
}

/// Returns the host's target triple, as `rustc -vV` names it.
fn host_triple() -> Result<String, Error> {
    let out = Command::new("rustc").arg("-vV").output().map_err(|source| Error::Spawn { program: "rustc", source })?;
    if !out.status.success() {
        return Err(Error::CommandFailed {
            command: "rustc -vV".to_owned(),
            stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines().find_map(|l| l.strip_prefix("host: ")).map(str::to_owned).ok_or_else(|| Error::Spawn {
        program: "rustc",
        source: io::Error::other("`rustc -vV` named no host"),
    })
}

/// Returns the names of the workspace's surface crates.
fn surface_crates(manifest_path: &Path) -> Result<Vec<String>, Error> {
    let meta = metadata::load(manifest_path)?;
    Ok(meta.packages.iter().filter(|p| p.placement().is_some_and(|pl| pl.role == "surface")).map(|p| p.name.clone()).collect())
}

/// Runs cargo in the workspace root, passing the job limit on to every build.
#[derive(Debug)]
pub(crate) struct Cargo {
    root: PathBuf,
    jobs: Option<u32>,
}

impl Cargo {
    /// Creates a runner for the workspace at `root`; `jobs` limits every build and test run.
    pub(crate) fn new(root: &Path, jobs: Option<u32>) -> Self {
        Self { root: root.to_owned(), jobs }
    }

    /// Returns the job limit every build is given.
    pub(crate) const fn jobs(&self) -> Option<u32> {
        self.jobs
    }

    /// Runs one cargo-backed lane.
    ///
    /// # Errors
    ///
    /// Returns [`Error::LaneFailed`] when a command exits unsuccessfully, [`Error::TimedOut`]
    /// when a Miri command runs past its limit, and [`Error::Spawn`] when one cannot start.
    pub(crate) fn lane(&self, lane: CargoLane, manifest_path: &Path) -> Result<(), Error> {
        match lane {
            CargoLane::Fmt => self.run(lane, "cargo", &["fmt", "--all", "--check"]),
            CargoLane::Clippy => self.run(lane, "cargo", &["clippy", "--workspace", "--all-targets", "--all-features", "--", "-D", "warnings"]),
            CargoLane::Hack => self.run(lane, "cargo", &["hack", "clippy", "--workspace", "--each-feature", "--all-targets", "--", "-D", "warnings"]),
            CargoLane::Deny => self.run(lane, "cargo", &["deny", "check"]),
            CargoLane::Msrv => {
                let msrv = metadata::load(manifest_path)?.rust_version()?;
                self.run(lane, "rustup", &["run", &msrv, "cargo", "check", "--workspace", "--all-targets"])
            }
            CargoLane::Nextest => {
                let threads = self.jobs.map(|j| j.to_string());
                // Once with each crate's default features, once with all of them: a test behind
                // a feature runs, and a default build is not left untested by `--all-features`.
                for features in [None, Some("--all-features")] {
                    let mut args = vec!["nextest", "run", "--workspace", "--profile", "ci"];
                    args.extend(features);
                    if let Some(threads) = &threads {
                        args.extend(["--test-threads", threads]);
                    }
                    self.run(lane, "cargo", &args)?;
                }
                Ok(())
            }
            CargoLane::Static => {
                // `--target` keeps build scripts and proc macros dynamic; a target of its own keeps
                // the static builds from invalidating the workspace's.
                let host = host_triple()?;
                let target = target_dir(&self.root).join("static");
                let target = target.to_string_lossy();
                // The runner's isolated cases, whose binary holds cleantest's constructor alone, and
                // the coexist fixture, whose binary holds worldports-host's too: one server for both.
                let runner = ["test", "-p", "runner-tests", "--target", &host, "--test", "runner", "--", "isolated::"];
                let coexist = ["test", "-p", "coexist", "--target", &host, "--test", "coexist"];
                for flags in ["-C target-feature=+crt-static", "-C target-feature=+crt-static -C relocation-model=static"] {
                    for args in [&runner[..], &coexist[..]] {
                        self.run_with(lane, "cargo", args, &[("RUSTFLAGS", flags), ("CARGO_TARGET_DIR", &target)])?;
                    }
                }
                Ok(())
            }
            CargoLane::Miri => {
                self.run_limited(
                    lane,
                    &[
                        "+nightly",
                        "miri",
                        "test",
                        "-p",
                        "cleantest-contract",
                        "-p",
                        "cleantest-report",
                        "-p",
                        "cleantest-process",
                        "-p",
                        "cleantest-sim",
                        "--lib",
                        "--all-features",
                    ],
                    &[],
                    MIRI_LIMIT,
                )?;
                // The contract suite reads the host's real files beside the model, so isolation
                // is off; the compile-fail cases run rustc, which Miri cannot interpret.
                self.run_limited(
                    lane,
                    &["+nightly", "miri", "test", "-p", "contract-tests", "--test", "contract", "--", "--skip", "compile_fail"],
                    &[("MIRIFLAGS", "-Zmiri-disable-isolation")],
                    MIRI_LIMIT,
                )
            }
            CargoLane::Loom => {
                // The models build without `sim`, on loom's atomics, in a target of their own so
                // the `--cfg` builds never invalidate the workspace's.
                let target = target_dir(&self.root).join("loom");
                let target = target.to_string_lossy();
                let args = ["test", "-p", "cleantest-process", "--lib", "--no-default-features", "--release", "loom"];
                self.run_with(lane, "cargo", &args, &[("RUSTFLAGS", "--cfg loom"), ("CARGO_TARGET_DIR", &target)])?;
                for mutant in MUTANTS {
                    let flags = format!("--cfg loom --cfg cleantest_mutant=\"{mutant}\"");
                    let status = self
                        .command(lane, "cargo", &args, &[("RUSTFLAGS", &flags), ("CARGO_TARGET_DIR", &target)])
                        .status()
                        .map_err(|source| Error::Spawn { program: "cargo", source })?;
                    if status.success() {
                        return Err(Error::MutantSurvived { mutant });
                    }
                    println!("xtask loom: with the mutant `{mutant}`, a model fails, as it must");
                }
                Ok(())
            }
            CargoLane::SemverChecks => {
                let surface = surface_crates(manifest_path)?;
                if surface.is_empty() {
                    println!("xtask semver-checks: no surface crate, so nothing to compare");
                    return Ok(());
                }
                let mut args = vec!["semver-checks", "--baseline-rev", SEMVER_BASELINE];
                for name in &surface {
                    args.extend(["--package", name]);
                }
                self.run(lane, "cargo", &args)
            }
            CargoLane::Doc => {
                let surface = surface_crates(manifest_path)?;
                if surface.is_empty() {
                    println!("xtask doc: no surface crate, so no doc tests");
                    return Ok(());
                }
                let mut test = vec!["test", "--doc"];
                let mut doc = vec!["doc", "--no-deps", "--all-features"];
                for name in &surface {
                    test.extend(["--package", name]);
                    doc.extend(["--package", name]);
                }
                self.run(lane, "cargo", &test)?;
                // A broken intra-doc link is an error: the docs are part of the surface.
                self.run_with(lane, "cargo", &doc, &[("RUSTDOCFLAGS", "-D warnings")])
            }
        }
    }

    fn run(&self, lane: CargoLane, program: &'static str, args: &[&str]) -> Result<(), Error> {
        self.run_with(lane, program, args, &[])
    }

    fn run_with(&self, lane: CargoLane, program: &'static str, args: &[&str], env: &[(&str, &str)]) -> Result<(), Error> {
        let status = self.command(lane, program, args, env).status().map_err(|source| Error::Spawn { program, source })?;
        if status.success() { Ok(()) } else { Err(Error::LaneFailed { lane: lane.name(), status }) }
    }

    /// Runs cargo with `args`, stopping it and failing when it runs past `limit`.
    fn run_limited(&self, lane: CargoLane, args: &[&str], env: &[(&str, &str)], limit: Duration) -> Result<(), Error> {
        let program = "cargo";
        let mut child = self.command(lane, program, args, env).spawn().map_err(|source| Error::Spawn { program, source })?;
        let started = Instant::now();
        loop {
            if let Some(status) = child.try_wait().map_err(|source| Error::Spawn { program, source })? {
                return if status.success() { Ok(()) } else { Err(Error::LaneFailed { lane: lane.name(), status }) };
            }
            if started.elapsed() >= limit {
                // The lane fails either way; a kill that loses the race with the exit changes nothing.
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::TimedOut { lane: lane.name(), limit });
            }
            thread::sleep(Duration::from_millis(500));
        }
    }

    /// Returns the command for `program args`, run in the workspace root with the job limit.
    fn command(&self, lane: CargoLane, program: &'static str, args: &[&str], env: &[(&str, &str)]) -> Command {
        println!("xtask {}: {program} {}", lane.name(), args.join(" "));
        let mut command = Command::new(program);
        command.args(args).current_dir(&self.root).envs(env.iter().copied());
        if let Some(jobs) = self.jobs {
            command.env("CARGO_BUILD_JOBS", jobs.to_string());
        }
        command
    }
}
