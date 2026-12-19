//! The xtask's errors: one enum for every lane, with a typed enum per lane whose failures carry
//! data.

use std::{io, path::PathBuf, process::ExitStatus, time::Duration};

use thiserror::Error;

use crate::file_length::LIMIT;

/// Why a lane did not pass.
#[derive(Debug, Error)]
pub(crate) enum Error {
    /// The command line did not parse.
    #[error("{0}")]
    Usage(String),
    /// A program could not be started.
    #[error("could not start `{program}`: {source}")]
    Spawn { program: &'static str, source: io::Error },
    /// A cargo-backed lane exited unsuccessfully.
    #[error("lane `{lane}` failed ({status})")]
    LaneFailed { lane: &'static str, status: ExitStatus },
    /// A loom model passed with a fence dropped: the fence is not shown load-bearing.
    #[error("lane `loom`: the models pass with the mutant `{mutant}`, so nothing shows what it removes is needed")]
    MutantSurvived { mutant: &'static str },
    /// A cargo-backed lane ran past its time limit and was stopped.
    #[error("lane `{lane}` ran past its limit of {}s and was stopped", limit.as_secs())]
    TimedOut { lane: &'static str, limit: Duration },
    /// A command a lane reads exited unsuccessfully; its standard error is kept.
    #[error("`{command}` failed:\n{stderr}")]
    CommandFailed { command: String, stderr: String },
    /// `cargo metadata`'s output was not the expected JSON.
    #[error("`cargo metadata` output did not parse: {0}")]
    MetadataJson(#[from] serde_json::Error),
    /// No workspace member declares the `rust-version` the MSRV lane builds with.
    #[error("`cargo metadata`: no member declares `rust-version`")]
    NoRustVersion,
    /// A file or directory could not be read or written.
    #[error("{}: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    /// A YAML file is not what its lane reads.
    #[error("{}: {source}", path.display())]
    Yaml { path: PathBuf, source: serde_yaml_ng::Error },
    /// A Rust source file does not parse.
    #[error("{}: does not parse: {source}", path.display())]
    Parse { path: PathBuf, source: syn::Error },
    /// `catalogue-regen` found snapshots that differ from the installed man pages.
    #[error("catalogue-regen: {0} problem(s)")]
    Catalogue(usize),
    /// A catalogue row or man page is not what the extraction reads.
    #[error("catalogue: {0}")]
    CatalogueData(#[from] CatalogueError),
    /// `layercheck` refused the workspace.
    #[error("layercheck refused {0} item(s)")]
    Layering(usize),
    /// `file-length` found files over the limit.
    #[error("{0} file(s) exceed {LIMIT} lines")]
    TooLong(usize),
    /// `device-names` found lines under `crates/` that name a device family's software stack.
    #[error("device-names: {0} line(s) under crates/ name a device")]
    DeviceNames(usize),
    /// `private-paths` found tracked lines naming what only the author has.
    #[error("private-paths: {0} tracked line(s) name what no clone has")]
    PrivatePaths(usize),
    /// `private-paths --plants` missed planted citations.
    #[error("private-paths --plants: {0} planted citation(s) missed")]
    PrivatePathsPlants(usize),
    /// `fixture-lints` found a fixture whose probe clippy does not lint: one finding per entry.
    #[error("fixture-lints: {}", .0.join("; "))]
    FixtureLints(Vec<String>),
    /// `zerocost` found the builds differ, or a generated symbol: one finding per entry.
    #[error("zerocost refused: {}", .0.join("; "))]
    ZeroCost(Vec<String>),
    /// `public-api` found these crates' API is not their snapshot.
    #[error("public API differs from its snapshot: {}", .0.join(", "))]
    PublicApi(Vec<String>),
    /// `readme-sync` found a page not what it shows.
    #[error("readme-sync: {0} problem(s)")]
    ReadmeSync(usize),
    /// `must-fail` found a shape nothing plants, or a plant that passed.
    #[error("must-fail: {0} problem(s)")]
    MustFail(usize),
    /// `ceremony` measured a program above its pinned value.
    #[error("ceremony: {0} problem(s)")]
    Ceremony(usize),
    /// A pattern a data file supplies does not compile.
    #[error(transparent)]
    Pattern(#[from] PatternError),
    /// `prod-graph` found a YAML crate or proptest in a production graph, or proptest where
    /// `generate` is off.
    #[error("prod-graph: {0}")]
    ProdGraph(#[from] ProdGraphError),
    /// `regressions` found saved failures malformed, misnamed or not run.
    #[error("regressions: {0} problem(s)")]
    Regressions(usize),
    /// `regressions` built the runner alone and its feature-gated test did not run.
    #[error("regressions: `tests::generate_needs_the_feature` did not run: is `generate` on in the runner's own build?")]
    GenerateTestNotRun,
    /// `world-lint` could not read its data or its sources, or could not run a check.
    #[error("world-lint: {0}")]
    WorldLint(#[from] WorldLintError),
    /// `world-lint` found problems (or, with `--plants`, missed plants).
    #[error("world-lint: {0} problem(s)")]
    WorldLintFailed(usize),
}

impl Error {
    /// Returns a closure that wraps an I/O error with the path it concerns.
    pub(crate) fn io(path: impl Into<PathBuf>) -> impl FnOnce(io::Error) -> Self {
        let path = path.into();
        move |source| Self::Io { path, source }
    }

    /// Returns a closure that wraps a YAML error with the file it concerns.
    pub(crate) fn yaml(path: impl Into<PathBuf>) -> impl FnOnce(serde_yaml_ng::Error) -> Self {
        let path = path.into();
        move |source| Self::Yaml { path, source }
    }

    /// Returns a closure that wraps a parse error with the file it concerns.
    pub(crate) fn parse(path: impl Into<PathBuf>) -> impl FnOnce(syn::Error) -> Self {
        let path = path.into();
        move |source| Self::Parse { path, source }
    }

    /// Returns the error for a command that exited unsuccessfully, keeping its standard error.
    pub(crate) fn command(program: &str, args: &[&str], stderr: &[u8]) -> Self {
        Self::CommandFailed {
            command: format!("{program} {}", args.join(" ")),
            stderr: String::from_utf8_lossy(stderr).into_owned(),
        }
    }
}

/// A pattern a data file supplies that does not compile.
#[derive(Debug, Error)]
#[error("/{pattern}/: {source}")]
pub(crate) struct PatternError {
    pub(crate) pattern: String,
    pub(crate) source: Box<fancy_regex::Error>,
}

/// Why the catalogue's rows or man pages could not be read.
#[derive(Debug, Error)]
pub(crate) enum CatalogueError {
    /// A row's first key is not its `sources:` list.
    #[error("{file}: row `{entry}` has no `sources: [..]` as its first key")]
    NoSources { file: String, entry: String },
    /// A source is not written `name.section`.
    #[error("`{0}` is not a page (`name.section`)")]
    NotAPage(String),
}

/// What `prod-graph` found in a production dependency graph.
#[derive(Debug, Error)]
pub(crate) enum ProdGraphError {
    /// A production graph reaches a test-side cleantest crate, a YAML crate, a TOML reader or
    /// proptest.
    #[error("{package}: {}", crates.join(", "))]
    Banned { package: String, crates: Vec<String> },
    /// `cleantest` with its default features reaches proptest.
    #[error("cleantest with its default features (`generate` off) pulls in {0}")]
    ProptestByDefault(String),
    /// `cleantest` with `generate` shows no proptest, so the check above proves nothing.
    #[error("cleantest with `generate` shows no proptest: the check cannot see it")]
    ProptestInvisible,
    /// The workspace declares no crate prefix, so the test-side crates cannot be told.
    #[error("`[workspace.metadata.cleantest]` declares no `prefix`")]
    NoPrefix,
    /// The world-only fixture's graph or release artefacts hold what production must not.
    #[error("worldonly: {}", .0.join("; "))]
    WorldOnly(Vec<String>),
    /// `--plants`: a planted cost the world-only check passed.
    #[error("the world-only check passed {}", .0.join("; "))]
    PlantsMissed(Vec<String>),
    /// The workspace manifest has no `members = ` line to narrow for the fixture's copy.
    #[error("{}: no `members = ` line", .0.display())]
    NoMembers(PathBuf),
}

/// Why `world-lint` could not read its sources or run a check.
#[derive(Debug, Error)]
pub(crate) enum WorldLintError {
    /// A pinned source crate is not unpacked in the cargo registry.
    #[error(
        "{name} {version} is not in the cargo registry ({}): fetch it (`cargo fetch` in a crate that depends on it) or change its pin in sources.yaml",
        registry.display()
    )]
    NotInRegistry { name: String, version: String, registry: PathBuf },
    /// The toolchain has no `rust-src` component to walk.
    #[error(
        "std's sources are not installed for {} (the generator walks them): `rustup component add rust-src` for the pinned toolchain, or point WORLD_LINT_RUST_SRC at a library/std/src",
        sysroot.display()
    )]
    NoStdSources { sysroot: PathBuf },
    /// Modules the walk cannot read, so their exports would be missed.
    #[error("the walk cannot read {} module(s), so it would miss their exports:\n  {}", .0.len(), .0.join("\n  "))]
    Unparsed(Vec<String>),
    /// The oracle crate the list is checked against does not build.
    #[error("the oracle crate does not build: {0}")]
    OracleBuild(String),
    /// Neither `CARGO_HOME` nor a home directory says where the registry is.
    #[error("neither `CARGO_HOME` nor `HOME` is set, so the cargo registry cannot be found")]
    NoCargoHome,
}
