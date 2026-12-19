//! The workspace as `cargo metadata --no-deps` reports it, with cleantest's own keys.

use std::{
    env,
    path::{Path, PathBuf},
    process::Command,
};

use serde::Deserialize;
use serde_json::Value;

use crate::error::Error;

/// The world contract's crate: the release every world implements, always pinned exactly.
pub(crate) const WORLD_CONTRACT: &str = "worldports";

/// The workspace: its root, its members, and its tier list.
#[derive(Debug, Deserialize)]
pub(crate) struct Metadata {
    pub(crate) workspace_root: PathBuf,
    pub(crate) packages: Vec<Package>,
    #[serde(default)]
    metadata: Option<WorkspaceKeys>,
}

#[derive(Debug, Default, Deserialize)]
struct WorkspaceKeys {
    #[serde(default)]
    cleantest: Option<TierList>,
}

/// `[workspace.metadata.cleantest]`. An unknown key is refused, so a key the lanes no longer read
/// (a hand list of pins) cannot sit there looking like it is checked.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct TierList {
    #[serde(default)]
    tiers: Vec<Tier>,
    /// The project prefix of the crates that ship; a package under `tests/` never carries it.
    #[serde(default)]
    prefix: Option<String>,
}

/// One tier of `[workspace.metadata.cleantest] tiers`, listed bottom first.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "kebab-case", deny_unknown_fields)]
pub(crate) struct Tier {
    pub(crate) name: String,
    /// Usable from any tier: the tier order does not apply to edges into it.
    #[serde(default)]
    pub(crate) cross_cutting: bool,
    /// What its crates are for.
    #[expect(dead_code, reason = "said in the manifest for its reader; every tier must say it")]
    owns: String,
}

/// A workspace member.
#[derive(Debug, Deserialize)]
pub(crate) struct Package {
    pub(crate) name: String,
    pub(crate) version: String,
    pub(crate) manifest_path: PathBuf,
    pub(crate) rust_version: Option<String>,
    /// The registries it may be published to: `None` for any, empty for `publish = false`.
    #[serde(default)]
    pub(crate) publish: Option<Vec<String>>,
    #[serde(default)]
    metadata: Option<PackageKeys>,
    pub(crate) dependencies: Vec<Dependency>,
}

#[derive(Debug, Default, Deserialize)]
struct PackageKeys {
    #[serde(default)]
    cleantest: Option<Placement>,
}

/// A member's `[package.metadata.cleantest]`: where it sits and what it promises.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Placement {
    pub(crate) tier: String,
    pub(crate) role: String,
    /// Depends on no workspace crate at all.
    #[serde(default)]
    pub(crate) leaf: bool,
}

/// A declared dependency of a member.
#[derive(Debug, Deserialize)]
pub(crate) struct Dependency {
    pub(crate) name: String,
    /// `None` for a normal dependency, else `"dev"` or `"build"`.
    pub(crate) kind: Option<String>,
    /// Set for a path dependency.
    pub(crate) path: Option<PathBuf>,
    /// Where it comes from when not a path: `git+<url>?rev=<rev>#<commit>` for a git pin.
    #[serde(default)]
    pub(crate) source: Option<String>,
    /// The version requirement, `*` when the manifest gives none.
    #[serde(default)]
    pub(crate) req: Option<String>,
}

impl Dependency {
    /// Returns whether it comes from a git repository.
    pub(crate) fn is_git(&self) -> bool {
        self.source.as_deref().is_some_and(|s| s.starts_with("git+"))
    }
}

impl Metadata {
    /// Returns the tiers, bottom first.
    pub(crate) fn tiers(&self) -> &[Tier] {
        self.metadata.as_ref().and_then(|m| m.cleantest.as_ref()).map_or(&[], |t| &t.tiers)
    }

    /// Returns the project prefix, when the root manifest declares one.
    pub(crate) fn prefix(&self) -> Option<&str> {
        self.metadata.as_ref().and_then(|m| m.cleantest.as_ref()).and_then(|t| t.prefix.as_deref())
    }

    /// Returns the workspace's `rust-version`, read from the members (they inherit one value).
    ///
    /// # Errors
    ///
    /// Returns [`Error::NoRustVersion`] when no member declares one.
    pub(crate) fn rust_version(&self) -> Result<String, Error> {
        self.packages.iter().find_map(|p| p.rust_version.clone()).ok_or(Error::NoRustVersion)
    }
}

impl Package {
    /// Returns the member's placement, if its manifest declares one.
    pub(crate) fn placement(&self) -> Option<&Placement> {
        self.metadata.as_ref().and_then(|m| m.cleantest.as_ref())
    }

    /// Returns the member's directory.
    pub(crate) fn dir(&self) -> &Path {
        self.manifest_path.parent().unwrap_or(&self.manifest_path)
    }
}

/// Runs `cargo metadata --no-deps` on the workspace whose root manifest is `manifest_path`.
///
/// # Errors
///
/// Returns an error when cargo cannot be run, fails, or prints something that does not parse.
pub(crate) fn load(manifest_path: &Path) -> Result<Metadata, Error> {
    let out = Command::new("cargo")
        .args(["metadata", "--format-version", "1", "--no-deps", "--offline", "--manifest-path"])
        .arg(manifest_path)
        .output()
        .map_err(|source| Error::Spawn { program: "cargo", source })?;
    if !out.status.success() {
        return Err(Error::command("cargo", &["metadata", "--no-deps"], &out.stderr));
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// Runs `cargo metadata` with the resolved graph (dependencies included) on the workspace whose
/// root manifest is `manifest_path`.
///
/// # Errors
///
/// Returns an error when cargo cannot be run, fails, or prints something that does not parse.
pub(crate) fn resolved(manifest_path: &Path) -> Result<Value, Error> {
    let out = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args(["metadata", "--format-version", "1", "--offline", "--manifest-path"])
        .arg(manifest_path)
        .output()
        .map_err(|source| Error::Spawn { program: "cargo", source })?;
    if !out.status.success() {
        return Err(Error::command("cargo", &["metadata"], &out.stderr));
    }
    Ok(serde_json::from_slice(&out.stdout)?)
}

/// One package of the resolved graph: where cargo takes it from, the repository it names, and
/// the crates it requires.
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Release {
    pub(crate) name: String,
    /// `registry+<url>` for a registry release, `git+<url>` for git, `None` for a path (a
    /// member, a path dependency or a path `[patch]`).
    #[serde(default)]
    pub(crate) source: Option<String>,
    #[serde(default)]
    pub(crate) repository: Option<String>,
    #[serde(default)]
    pub(crate) dependencies: Vec<Requirement>,
}

/// A crate a resolved package requires: its name and the kind (`None` for a normal dependency,
/// `dev`, `build`).
#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Requirement {
    pub(crate) name: String,
    #[serde(default)]
    pub(crate) kind: Option<String>,
}

/// Returns every package of the workspace's resolved graph.
///
/// # Errors
///
/// As [`resolved`], and [`Error::MetadataJson`] when a package does not read.
pub(crate) fn releases(manifest_path: &Path) -> Result<Vec<Release>, Error> {
    let meta = resolved(manifest_path)?;
    Ok(serde_json::from_value(meta["packages"].clone())?)
}
