//! The lane's data files, all YAML under `xtask/world-lint/` (a consumer passes its own lane
//! file with `--config`): what is scanned, the generator's input, the reviewed exclusions and
//! the dependency allowlist.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::{Deserialize, de::DeserializeOwned};

use crate::error::Error;

/// Returns where the lane's shipped data lives: beside the xtask's own manifest, so a consumer that runs
/// this xtask against its workspace (`--manifest-path`) reads cleantest's lists.
pub(crate) fn data_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("world-lint")
}

/// Reads one YAML file.
///
/// # Errors
///
/// Returns an error when the file does not read or does not parse as `T`.
pub(crate) fn load<T: DeserializeOwned>(path: &Path) -> Result<T, Error> {
    let text = fs::read_to_string(path).map_err(Error::io(path))?;
    serde_yaml_ng::from_str(&text).map_err(Error::yaml(path))
}

/// `lane.yaml`: what the lane scans in one workspace.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Lane {
    /// The SUT crates: every crate tested through cleantest. Their production code (library
    /// and binaries, default features, no `cfg(test)`) is scanned.
    pub(crate) suts: Vec<String>,
    /// The world's own crates (`worldports-host` and `cleantest-contract`, whose worlds make the calls): the
    /// dependency walk ends at them, and they are never scanned.
    #[serde(default)]
    pub(crate) world: Vec<String>,
    /// The contract crates (`worldports`): they make no call, so each is linted with the list
    /// like a SUT (from a copy of its resolved source, every feature on), and the dependency walk
    /// reads it like any dependency.
    #[serde(default)]
    pub(crate) contract: Vec<String>,
    /// The calls a contract crate makes all the same, each named by its file and its path with
    /// the reason it is there. A call the lint finds that no entry names fails the lane, and so
    /// does an entry that names no call.
    #[serde(default)]
    pub(crate) contract_calls: Vec<ContractCalls>,
    /// The adapter crates (`cleantest-<lib>`, one per library): each wraps a library behind a
    /// world door, so a runtime crate's kernel features may reach a SUT through one, and the
    /// dependency walk ends at it as at a world crate.
    #[serde(default)]
    pub(crate) adapters: Vec<String>,
    /// The SUTs whose release binary proves, by `nm`, that it instantiates none of a runtime
    /// crate's kernel entry points: the other way a kernel feature may be on in a SUT's graph.
    #[serde(default)]
    pub(crate) nm_proofs: Vec<NmProof>,
    /// Provider crates and the module that holds their simulated library (`sim`): the
    /// no-state-outside-the-world scan.
    #[serde(default)]
    pub(crate) providers: Vec<Provider>,
    /// The consumer's own allowlist entries, added to the shipped one.
    #[serde(default)]
    pub(crate) allow: Vec<Allowed>,
    /// A sample snippet that must be an excerpt of the generated list (cleantest's
    /// `tests/runner/fixtures/programs/clippy.toml`).
    #[serde(default)]
    pub(crate) excerpts: Vec<PathBuf>,
    /// The generator runs and its list is diffed against the shipped one (cleantest's own CI;
    /// a consumer uses the shipped list as it is).
    #[serde(default)]
    pub(crate) regen: bool,
    /// The door-pair check (cleantest's own workspace only).
    #[serde(default)]
    pub(crate) doors: Option<DoorsConfig>,
    /// The run process's own kernel calls, each file's listed with its reason (cleantest's own
    /// workspace only).
    #[serde(default)]
    pub(crate) run_process: Option<super::run_calls::RunProcess>,
}

/// The calls one file of a contract crate makes, with the reason they share.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContractCalls {
    #[serde(rename = "crate")]
    pub(crate) package: String,
    /// The file, from the crate's folder (`src/conformance/sim.rs`).
    pub(crate) file: PathBuf,
    /// The denied paths it calls, as clippy names them (`std::thread::spawn`).
    pub(crate) calls: Vec<String>,
    pub(crate) why: String,
}

/// A SUT whose release binary `bin` is the `nm` proof of its kernel features.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct NmProof {
    pub(crate) sut: String,
    /// The binary target built in release and read with `nm`.
    pub(crate) bin: String,
}

/// A provider crate's simulated-library module.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Provider {
    #[serde(rename = "crate")]
    pub(crate) package: String,
    pub(crate) module: String,
}

/// `sources.yaml`: the generator's input.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Sources {
    pub(crate) target: String,
    pub(crate) crates: Vec<CrateSource>,
    pub(crate) std: StdSource,
    /// Rows outside the walked crates' functions (the cycle-counter intrinsics), each with its
    /// reason.
    #[serde(default)]
    pub(crate) extra: Vec<Row>,
    /// The reason clippy prints, by the longest matching path prefix.
    pub(crate) reasons: Vec<Reason>,
    /// The reason for a path no prefix matches.
    pub(crate) default_reason: String,
}

/// One walked crate.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CrateSource {
    pub(crate) name: String,
    pub(crate) version: String,
    /// The features the oracle builds it with (the walk reads every feature as on).
    #[serde(default)]
    pub(crate) features: Vec<String>,
    /// Bare cfgs a build script sets on the target.
    #[serde(default)]
    pub(crate) cfgs: Vec<String>,
    /// Only exports under these paths enter the universe (tokio: `tokio::fs`, ...); every
    /// export when empty.
    #[serde(default)]
    pub(crate) keep: Vec<String>,
    /// Entries carry `allow-invalid = true`: a consumer's feature set may not have them.
    #[serde(default)]
    pub(crate) allow_invalid: bool,
}

/// The std modules walked from the toolchain's `rust-src`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StdSource {
    pub(crate) modules: Vec<StdModule>,
}

/// One std module: its path under `std` and its file under `library/std/src`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct StdModule {
    pub(crate) path: String,
    pub(crate) file: String,
}

/// A path and the reason clippy prints for it.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Row {
    pub(crate) path: String,
    pub(crate) reason: String,
}

/// A reason for every path under a prefix.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Reason {
    pub(crate) prefix: String,
    pub(crate) reason: String,
}

/// `exclusions.yaml`: one reviewed group of exports that make no system call.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Exclusion {
    /// Why no item of the group is a world call.
    pub(crate) reason: String,
    /// Exact paths, or `Type::*` for every method of a value type.
    pub(crate) items: Vec<String>,
}

/// `allowlist.yaml`: one crate a SUT's production code may depend on, and why.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Allowed {
    #[serde(rename = "crate")]
    pub(crate) package: String,
    pub(crate) class: Class,
    /// A runtime crate's features that reach the kernel (tokio's `fs`, `net`, ...): on in a SUT's
    /// graph only through an adapter crate, or with an `nm` proof.
    #[serde(default)]
    pub(crate) kernel_features: Vec<String>,
    /// A runtime crate's real I/O and timer entry points, as `nm -C` names them with `<` and `>`
    /// dropped (`tokio::time::sleep::sleep`): the `nm` proof finds none in the release binary.
    #[serde(default)]
    pub(crate) entry_points: Vec<String>,
    pub(crate) why: String,
}

/// Why a crate is allowed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum Class {
    /// It makes no system call.
    Pure,
    /// Its system calls are functions the generated deny-list names, so clippy flags each call
    /// a SUT writes (`libc`, `rustix`, `nix`).
    CallSiteDenied,
    /// Its runtime features are allowed; its kernel features only through an adapter crate or
    /// with an `nm` proof (`tokio`).
    Runtime,
    /// It reaches the kernel; only the world's own crates (`Host`, `SimWorld`) may depend on it.
    Wrapped,
}

/// The door-pair check's configuration: where the test world's answers, its declaration and
/// the cases live. What there is to answer is not configured: it is the contract's own table.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DoorsConfig {
    /// The test world's `src/`, relative to the workspace root.
    pub(crate) sim_src: PathBuf,
    /// The file holding the test world's `impl World`, relative to `sim_src`: the type it names
    /// for each part says whose the part is (its own, `Host`'s over its kernel, or a stand-in).
    pub(crate) world: PathBuf,
    /// Files or folders holding the test world's `impl Kernel` and the `ADMITTED` list of real
    /// calls it lets through, relative to `sim_src`. Empty for a world with no pass-through.
    #[serde(default)]
    pub(crate) kernel: Vec<PathBuf>,
    /// The test world's declaration of what it serves (`served.yaml`), relative to the
    /// workspace root.
    pub(crate) served: PathBuf,
    /// The cases' files or folders, relative to the workspace root.
    pub(crate) cases: Vec<PathBuf>,
    /// Where each part's own answers are written.
    pub(crate) parts: Vec<Part>,
}

/// One part of the world: where the test world's own type answers its trait.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Part {
    /// The part's name (`os`), as the contract names it.
    pub(crate) part: String,
    /// Files or folders holding the answers and their helpers, relative to `sim_src`.
    pub(crate) sim: Vec<PathBuf>,
}

/// `served.yaml`: what the test world serves of the contract, as its author declares it. The
/// door check holds the source to it, and the conformance run holds the world to it.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Served {
    /// The parts the world does not have: its `World` names the contract's stand-in.
    #[serde(default)]
    pub(crate) absent: Vec<Absent>,
    /// Whether the world's clock moves while a thread waits on it; where it does not, the
    /// conformance cases that wait on it are not run, and cover no door.
    pub(crate) clock_moves: bool,
    /// The calls of the parts it has that it does not serve, in groups with one reason each.
    #[serde(default)]
    pub(crate) unserved: Vec<Group>,
    /// The calls it serves that no case checks yet, in groups with one reason each.
    #[serde(default)]
    pub(crate) uncovered: Vec<Group>,
}

/// A part the world does not have.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Absent {
    pub(crate) part: String,
    pub(crate) why: String,
}

/// Calls named one by one, with the reason they share.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Group {
    pub(crate) why: String,
    /// For `uncovered:` only: the cases of the contract's suite that make the calls without
    /// listing them. Each must be a listed case the declaration serves and the world can run.
    #[serde(default)]
    pub(crate) suite: Vec<String>,
    pub(crate) doors: Vec<String>,
}
