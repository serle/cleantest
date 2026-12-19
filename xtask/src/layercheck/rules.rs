//! The layering rules, over `cargo metadata`'s view of the workspace.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    path::{Path, PathBuf},
    str::FromStr,
};

use thiserror::Error;

use crate::metadata::{Dependency, Metadata, Package, Release, WORLD_CONTRACT};

/// The tier of the device families' crates: the one that depends on the driver library.
const FAMILIES: &str = "families";
/// The driver library: its core crate, and the stem of its families' (`devlib-ibverbs`).
const DRIVER: &str = "devlib";

/// What a crate promises, declared as `role` in its manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    /// Semver, docs, doc tests; anyone above may depend on it.
    Surface,
    /// No promise; used only by crates of its own tier.
    Internal,
    /// A proc-macro leaf.
    Macros,
    /// A tier's test package, at `tests/<tier>/<tier>-tests`.
    Tests,
    /// A test-only crate whose manifest or crate boundary is what a test checks, under
    /// `tests/<tier>/fixtures/`.
    Fixture,
    /// An installed binary or a tool.
    Bin,
}

impl FromStr for Role {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        Ok(match s {
            "surface" => Self::Surface,
            "internal" => Self::Internal,
            "macros" => Self::Macros,
            "tests" => Self::Tests,
            "fixture" => Self::Fixture,
            "bin" => Self::Bin,
            _ => return Err(()),
        })
    }
}

/// One refusal.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub(crate) enum Violation {
    #[error("the root manifest has no `[workspace.metadata.cleantest] tiers` list")]
    NoTiers,
    #[error("`{package}` declares no `[package.metadata.cleantest]` tier and role")]
    Undeclared { package: String },
    #[error("`{package}` declares tier `{tier}`, which is not in the tier list")]
    UnknownTier { package: String, tier: String },
    #[error("`{package}` declares role `{role}` (roles: surface, internal, macros, tests, fixture, bin)")]
    UnknownRole { package: String, role: String },
    #[error("upward edge: `{from}` ({from_tier}) depends on `{to}` ({to_tier}){kind}")]
    Upward {
        from: String,
        from_tier: String,
        to: String,
        to_tier: String,
        kind: String,
    },
    #[error("`{from}` ({from_tier}) depends on `{to}`, internal to tier {to_tier}{kind}")]
    InternalAcrossTiers {
        from: String,
        from_tier: String,
        to: String,
        to_tier: String,
        kind: String,
    },
    #[error("`{from}` depends on the test package `{to}`, which nothing depends on{kind}")]
    OnTests { from: String, to: String, kind: String },
    #[error("`{from}` depends on the fixture `{to}`; only a test-only package of its tier may{kind}")]
    OnFixture { from: String, to: String, kind: String },
    #[error("`{package}` sits under `tests/` and may be published: a test-only package is `publish = false`")]
    TestsPublished { package: String },
    #[error("`{package}` sits under `tests/` at version `{version}`: a test-only package is `0.0.0`")]
    TestsVersioned { package: String, version: String },
    #[error("`{package}` sits under `tests/` with the project prefix `{prefix}-`: a test-only package is unprefixed")]
    TestsPrefixed { package: String, prefix: String },
    #[error("`{package}` (role `{role}`) sits at `{path}`; its place is {expected}")]
    Misplaced { package: String, role: String, path: String, expected: String },
    #[error("`{package}` has the test-only role `{role}` but sits at `{path}`, outside `tests/`")]
    TestRoleOutsideTests { package: String, role: String, path: String },
    #[error("`{from}` ships from `crates/` and depends on `{to}`, a package under `tests/`{kind}")]
    ShipsOnTestsTree { from: String, to: String, kind: String },
    #[error("`{from}` depends on the binary `{to}`{kind}")]
    OnBin { from: String, to: String, kind: String },
    #[error("`{from}` is a leaf and depends on the workspace crate `{to}`{kind}")]
    LeafDepends { from: String, to: String, kind: String },
    #[error("`{from}` takes `{dep}` from git: every dependency is a published release, from a registry, save those of `UNPUBLISHED`")]
    GitSource { from: String, dep: String },
    #[error("`{from}` requires `{dep}` as `{req}`, not one exact release (`=x.y.z`): the workspace pins it, so a later release is taken only by a deliberate bump")]
    PinInexact { from: String, dep: String, req: String },
    #[error("`{dep}` is required at more than one release ({}): the workspace pins it once", .reqs.join(", "))]
    PinnedTwice { dep: String, reqs: Vec<String> },
    #[error("`{dep}` resolves from {from}, not a registry: a pinned crate is the published release (a path `[patch]` or a `path =` key swaps it)")]
    PinNotPublished { dep: String, from: String },
    #[error("`{from}` ({tier}) depends on `{dep}`: only the `{FAMILIES}` tier depends on the driver library")]
    DriverOutsideFamilies { from: String, tier: String, dep: String },
    #[error("`{package}` ships from the `{FAMILIES}` tier and is not named `cleantest-sim-<family>`")]
    FamilyMisnamed { package: String },
}

/// A member, as the rules see it.
struct Node<'m> {
    name: &'m str,
    tier: &'m str,
    rank: usize,
    cross_cutting: bool,
    role: Role,
    leaf: bool,
    area: Area,
}

/// The top-level folder a member sits in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Area {
    /// `crates/`: what ships.
    Shipping,
    /// `tests/`: what never ships.
    Tests,
    /// Anywhere else (`xtask/`).
    Other,
}

/// Checks every member and edge; returns the refusals and the number of workspace edges seen.
pub(crate) fn check(meta: &Metadata, releases: &[Release]) -> (Vec<Violation>, usize) {
    let mut violations = Vec::new();
    let tiers = meta.tiers();
    if tiers.is_empty() {
        violations.push(Violation::NoTiers);
    }
    let root = canonical(&meta.workspace_root);
    let mut nodes = HashMap::new();
    for package in &meta.packages {
        if let Some(node) = node(package, meta, &root, meta.prefix(), &mut violations) {
            nodes.insert(canonical(package.dir()), node);
        }
    }
    pins(meta, releases, &mut violations);
    for package in &meta.packages {
        if let Some(node) = nodes.get(&canonical(package.dir())) {
            families(package, node, &mut violations);
        }
    }
    let mut edges = 0;
    for package in &meta.packages {
        for dep in &package.dependencies {
            let Some(path) = dep.path.as_deref().map(canonical) else { continue };
            let (Some(from), Some(to)) = (nodes.get(&canonical(package.dir())), nodes.get(&path)) else {
                continue;
            };
            if from.name == to.name {
                continue;
            }
            edges += 1;
            let runtime = dep.kind.as_deref().is_none_or(|k| k == "build");
            if from.area == Area::Shipping && to.area == Area::Tests && runtime {
                violations.push(Violation::ShipsOnTestsTree {
                    from: from.name.to_owned(),
                    to: to.name.to_owned(),
                    kind: kind_note(dep),
                });
            } else {
                edge(from, to, dep, &mut violations);
            }
        }
    }
    (violations, edges)
}

fn node<'m>(package: &'m Package, meta: &'m Metadata, root: &Path, prefix: Option<&str>, violations: &mut Vec<Violation>) -> Option<Node<'m>> {
    let name = || package.name.clone();
    let Some(placement) = package.placement() else {
        violations.push(Violation::Undeclared { package: name() });
        return None;
    };
    let Some((rank, tier)) = meta.tiers().iter().enumerate().find(|(_, t)| t.name == placement.tier) else {
        violations.push(Violation::UnknownTier {
            package: name(),
            tier: placement.tier.clone(),
        });
        return None;
    };
    let Ok(role) = placement.role.parse() else {
        violations.push(Violation::UnknownRole {
            package: name(),
            role: placement.role.clone(),
        });
        return None;
    };
    let area = place(package, &tier.name, role, &placement.role, root, violations);
    if area == Area::Tests {
        test_only_manifest(package, prefix, violations);
    }
    Some(Node {
        name: &package.name,
        tier: &tier.name,
        rank,
        cross_cutting: tier.cross_cutting,
        role,
        leaf: placement.leaf || role == Role::Macros,
        area,
    })
}

/// Checks that the driver library's crates are dependencies of the families tier alone, one way,
/// and that what ships from that tier is `cleantest-sim-<family>`.
fn families(package: &Package, node: &Node<'_>, violations: &mut Vec<Violation>) {
    if node.tier == FAMILIES {
        if node.area == Area::Shipping && !is_family(node.name) {
            violations.push(Violation::FamilyMisnamed { package: node.name.to_owned() });
        }
        return;
    }
    for dep in package
        .dependencies
        .iter()
        .filter(|d| d.name.strip_prefix(DRIVER).is_some_and(|rest| rest.is_empty() || rest.starts_with('-')))
    {
        violations.push(Violation::DriverOutsideFamilies {
            from: node.name.to_owned(),
            tier: node.tier.to_owned(),
            dep: dep.name.clone(),
        });
    }
}

/// Whether a crate's name is a device family's: `cleantest-sim-ibverbs`.
pub(crate) fn is_family(name: &str) -> bool {
    name.strip_prefix("cleantest-sim-").is_some_and(|family| !family.is_empty())
}

/// Whether a version requirement names one release: `=x.y.z`, with an optional pre-release or
/// build suffix. `=0.1` is a range (every `0.1.z`), so it is not exact.
fn exact(req: &str) -> bool {
    let Some(version) = req.strip_prefix('=') else {
        return false;
    };
    let core = version.trim().split(['-', '+']).next().unwrap_or_default();
    let parts: Vec<&str> = core.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// Returns the crates the workspace pins, derived from its requirements and the resolved graph
/// `releases`. The seeds are the world contract (`worldports`), every registry crate a member
/// requires at an exact release, and every normal dependency of a world crate (the contract's
/// repository) published under the contract's owner (`forkserver` and `childsafe` under
/// `worldports-host`). The set then takes every resolved package that names the same repository
/// as a seed (the publisher's other crates), so a crate cannot leave it by having its
/// requirement loosened, alone or with all its siblings. Repositories compare without a trailing
/// `/` or `.git`.
pub(crate) fn pinned(meta: &Metadata, releases: &[Release]) -> BTreeSet<String> {
    let members: BTreeSet<&str> = meta.packages.iter().map(|p| p.name.as_str()).collect();
    let mut seeds: BTreeSet<&str> = BTreeSet::from([WORLD_CONTRACT]);
    for dep in meta.packages.iter().flat_map(|p| &p.dependencies) {
        if dep.path.is_none() && !members.contains(dep.name.as_str()) && dep.req.as_deref().is_some_and(|r| r.starts_with('=')) {
            seeds.insert(&dep.name);
        }
    }
    let repo = |name: &str| releases.iter().find(|r| r.name == name).and_then(|r| r.repository.as_deref()).map(repository);
    if let Some(contract) = repo(WORLD_CONTRACT) {
        let owner = contract.rsplit_once('/').map_or(contract, |(o, _)| o).to_owned();
        let world = releases.iter().filter(|r| r.repository.as_deref().map(repository) == Some(contract));
        for dep in world.flat_map(|r| &r.dependencies).filter(|d| d.kind.is_none()) {
            if repo(&dep.name).is_some_and(|u| u.rsplit_once('/').is_some_and(|(o, _)| o == owner)) {
                seeds.insert(&dep.name);
            }
        }
    }
    let repositories: BTreeSet<&str> = seeds.iter().filter_map(|s| repo(s)).collect();
    let mut out: BTreeSet<String> = seeds.into_iter().map(str::to_owned).collect();
    out.extend(
        releases
            .iter()
            .filter(|r| r.repository.as_deref().is_some_and(|u| repositories.contains(repository(u))))
            .map(|r| r.name.clone()),
    );
    out
}

/// A repository URL without a trailing `/` or `.git`, so `…/forktools.git` is `…/forktools`.
fn repository(url: &str) -> &str {
    let url = url.trim_end_matches('/');
    url.strip_suffix(".git").unwrap_or(url)
}

/// The repositories read from git until the releases this workspace needs are published; the lock
/// file names the commit. Empty once they are.
const UNPUBLISHED: [&str; 2] = ["https://github.com/serle/worldports", "https://github.com/serle/devlib"];

/// Whether a package's `source` is a commit of one of [`UNPUBLISHED`].
pub(super) fn is_unpublished(source: &str) -> bool {
    let url = source.strip_prefix("git+").map(|s| s.split(['?', '#']).next().unwrap_or(s));
    url.is_some_and(|u| UNPUBLISHED.contains(&repository(u)))
}

/// Checks the dependencies' sources and pins: none from git but [`UNPUBLISHED`]'s; each pinned
/// crate (`pinned`) resolved from a registry or from there, and required by every member at one
/// exact release.
fn pins(meta: &Metadata, releases: &[Release], violations: &mut Vec<Violation>) {
    let pinned = pinned(meta, releases);
    for r in releases.iter().filter(|r| pinned.contains(&r.name)) {
        if !r.source.as_deref().is_some_and(|s| s.starts_with("registry+") || is_unpublished(s)) {
            violations.push(Violation::PinNotPublished {
                dep: r.name.clone(),
                from: r.source.clone().unwrap_or_else(|| "a path".to_owned()),
            });
        }
    }
    let mut reqs: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for package in &meta.packages {
        for dep in &package.dependencies {
            if dep.is_git() && !dep.source.as_deref().is_some_and(is_unpublished) {
                violations.push(Violation::GitSource {
                    from: package.name.clone(),
                    dep: dep.name.clone(),
                });
            }
            if !pinned.contains(&dep.name) {
                continue;
            }
            let req = dep.req.as_deref().unwrap_or("*");
            if exact(req) {
                reqs.entry(&dep.name).or_default().insert(req);
            } else {
                violations.push(Violation::PinInexact {
                    from: package.name.clone(),
                    dep: dep.name.clone(),
                    req: req.to_owned(),
                });
            }
        }
    }
    for (dep, reqs) in reqs {
        if reqs.len() > 1 {
            violations.push(Violation::PinnedTwice {
                dep: dep.to_owned(),
                reqs: reqs.into_iter().map(str::to_owned).collect(),
            });
        }
    }
}

/// Checks that a package under `tests/` is version `0.0.0` and carries no project prefix.
fn test_only_manifest(package: &Package, prefix: Option<&str>, violations: &mut Vec<Violation>) {
    if package.version != "0.0.0" {
        violations.push(Violation::TestsVersioned {
            package: package.name.clone(),
            version: package.version.clone(),
        });
    }
    if let Some(prefix) = prefix
        && package.name.starts_with(&format!("{prefix}-"))
    {
        violations.push(Violation::TestsPrefixed {
            package: package.name.clone(),
            prefix: prefix.to_owned(),
        });
    }
}

/// Checks that a member sits where its role puts it: a test-only package under `tests/`, as
/// `tests/<tier>/<tier>-tests` or `tests/<tier>/fixtures/<name>`, and `publish = false`; nothing
/// else under `tests/`, and no test-only role outside it.
fn place(package: &Package, tier: &str, role: Role, role_name: &str, root: &Path, violations: &mut Vec<Violation>) -> Area {
    let dir = canonical(package.dir());
    let rel = dir.strip_prefix(root).unwrap_or(&dir);
    let parts: Vec<_> = rel.iter().filter_map(|c| c.to_str()).collect();
    let path = rel.display().to_string();
    let misplaced = |expected: String| Violation::Misplaced {
        package: package.name.clone(),
        role: role_name.to_owned(),
        path: path.clone(),
        expected,
    };
    let area = match parts.first().copied() {
        Some("crates") => Area::Shipping,
        Some("tests") => Area::Tests,
        _ => Area::Other,
    };
    let test_only = matches!(role, Role::Tests | Role::Fixture);
    if area != Area::Tests {
        if test_only {
            violations.push(Violation::TestRoleOutsideTests {
                package: package.name.clone(),
                role: role_name.to_owned(),
                path,
            });
        }
        return area;
    }
    if package.publish.as_ref().is_none_or(|registries| !registries.is_empty()) {
        violations.push(Violation::TestsPublished { package: package.name.clone() });
    }
    let tests_dir = format!("{tier}-tests");
    match role {
        Role::Tests if parts != ["tests", tier, tests_dir.as_str()] => violations.push(misplaced(format!("`tests/{tier}/{tests_dir}`"))),
        Role::Fixture if !matches!(parts.as_slice(), ["tests", t, "fixtures", _] if *t == tier) => {
            violations.push(misplaced(format!("`tests/{tier}/fixtures/<name>`")));
        }
        Role::Tests | Role::Fixture => {}
        Role::Surface | Role::Internal | Role::Macros | Role::Bin => violations.push(misplaced("`crates/`".to_owned())),
    }
    area
}

/// The dependency kind as a refusal shows it: empty for a normal dependency.
fn kind_note(dep: &Dependency) -> String {
    dep.kind.as_deref().map(|k| format!(" (a {k}-dependency)")).unwrap_or_default()
}

fn edge(from: &Node<'_>, to: &Node<'_>, dep: &Dependency, violations: &mut Vec<Violation>) {
    let kind = kind_note(dep);
    let (f, t) = (from.name.to_owned(), to.name.to_owned());
    if from.leaf {
        violations.push(Violation::LeafDepends {
            from: f.clone(),
            to: t.clone(),
            kind: kind.clone(),
        });
    }
    if !to.cross_cutting && to.rank > from.rank {
        violations.push(Violation::Upward {
            from: f.clone(),
            from_tier: from.tier.to_owned(),
            to: t.clone(),
            to_tier: to.tier.to_owned(),
            kind: kind.clone(),
        });
    }
    match to.role {
        Role::Internal if from.tier != to.tier => {
            violations.push(Violation::InternalAcrossTiers {
                from: f,
                from_tier: from.tier.to_owned(),
                to: t,
                to_tier: to.tier.to_owned(),
                kind,
            });
        }
        Role::Tests => violations.push(Violation::OnTests { from: f, to: t, kind }),
        Role::Fixture if !(matches!(from.role, Role::Tests | Role::Fixture) && from.tier == to.tier) => {
            violations.push(Violation::OnFixture { from: f, to: t, kind });
        }
        Role::Bin => violations.push(Violation::OnBin { from: f, to: t, kind }),
        Role::Surface | Role::Internal | Role::Macros | Role::Fixture => {}
    }
}

/// Resolves `..` and links so that two spellings of one folder compare equal.
fn canonical(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}
