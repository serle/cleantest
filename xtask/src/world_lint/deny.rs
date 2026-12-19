//! The deny-list, generated.
//!
//! The universe is every function and method `libc`, `rustix`, `nix`, tokio's I/O modules and
//! std's system-call modules export on the target (`walk.rs`, over the registry's sources at the
//! pinned versions and the toolchain's `rust-src`). The list is the universe minus the reviewed
//! exclusions (`exclusions.yaml`: functions that make no system call, each group with its
//! reason), plus the extra rows of `sources.yaml`, each entry with the reason its path prefix
//! gives. An export nobody reviewed is denied: a miss fails closed (noisy), never open. The
//! oracle (`clippy::oracle`, in `clippy.rs`) then drops the paths clippy cannot resolve on the
//! target.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use super::{
    cfg::Target,
    data::{Exclusion, Sources},
    walk::{Kind, Tree},
};
use crate::error::{Error, WorldLintError};

/// One export of a walked crate.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Candidate {
    pub(crate) path: String,
    pub(crate) kind: Kind,
    pub(crate) allow_invalid: bool,
}

/// One entry of the generated list.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Entry {
    pub(crate) path: String,
    pub(crate) reason: String,
    pub(crate) allow_invalid: bool,
}

/// What the generator read and what it dropped.
#[derive(Debug, Default)]
pub(crate) struct Universe {
    pub(crate) candidates: Vec<Candidate>,
    /// The walked crates and versions, for the list's header.
    pub(crate) inputs: Vec<String>,
}

/// The registry's unpacked sources (`$CARGO_HOME/registry/src/*/`).
fn registry_crate(name: &str, version: &str) -> Result<PathBuf, Error> {
    let home = match env::var_os("CARGO_HOME") {
        Some(home) => PathBuf::from(home),
        None => env::home_dir().ok_or(WorldLintError::NoCargoHome)?.join(".cargo"),
    };
    let src = home.join("registry/src");
    let dirs = fs::read_dir(&src).map_err(Error::io(&src))?;
    for d in dirs.flatten() {
        let candidate = d.path().join(format!("{name}-{version}"));
        if candidate.join("src/lib.rs").is_file() {
            return Ok(candidate);
        }
    }
    Err(WorldLintError::NotInRegistry {
        name: name.to_owned(),
        version: version.to_owned(),
        registry: src,
    }
    .into())
}

/// Returns the toolchain's std sources: `WORLD_LINT_RUST_SRC`, else the active sysroot's `rust-src`.
///
/// # Errors
///
/// Returns an error naming the component to add when neither exists.
pub(crate) fn std_src(root: &Path) -> Result<PathBuf, Error> {
    if let Some(dir) = env::var_os("WORLD_LINT_RUST_SRC") {
        return Ok(PathBuf::from(dir));
    }
    let out = Command::new("rustc")
        .current_dir(root)
        .args(["--print", "sysroot"])
        .output()
        .map_err(|source| Error::Spawn { program: "rustc", source })?;
    let sysroot = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let src = sysroot.join("lib/rustlib/src/rust/library/std/src");
    if src.join("lib.rs").is_file() {
        Ok(src)
    } else {
        Err(WorldLintError::NoStdSources { sysroot }.into())
    }
}

/// Walks every source crate and std's modules.
///
/// # Errors
///
/// Returns an error when a source is missing or does not parse.
pub(crate) fn universe(sources: &Sources, std_src: &Path) -> Result<Universe, Error> {
    let mut u = Universe::default();
    for c in &sources.crates {
        let dir = registry_crate(&c.name, &c.version)?;
        let tree = Tree::walk_crate(&dir.join("src/lib.rs"), Target { set: c.cfgs.clone() })?;
        refuse_unparsed(&tree)?;
        let crate_name = c.name.replace('-', "_");
        for e in tree.exports(&crate_name) {
            if c.keep.is_empty() || c.keep.iter().any(|k| e.path == *k || e.path.starts_with(&format!("{k}::"))) {
                u.candidates.push(Candidate {
                    path: e.path,
                    kind: e.kind,
                    allow_invalid: c.allow_invalid,
                });
            }
        }
        u.inputs.push(format!("{} {}", c.name, c.version));
    }
    let modules: Vec<(String, String)> = sources.std.modules.iter().map(|m| (m.path.clone(), m.file.clone())).collect();
    let tree = Tree::walk_modules(std_src, &modules, Target::default())?;
    refuse_unparsed(&tree)?;
    for e in tree.exports("std") {
        u.candidates.push(Candidate {
            path: e.path,
            kind: e.kind,
            allow_invalid: false,
        });
    }
    u.inputs.push(format!("std ({})", sources.std.modules.iter().map(|m| m.path.as_str()).collect::<Vec<_>>().join(", ")));
    u.candidates.sort();
    u.candidates.dedup_by(|a, b| a.path == b.path);
    Ok(u)
}

fn refuse_unparsed(tree: &Tree) -> Result<(), Error> {
    if tree.unparsed.is_empty() {
        Ok(())
    } else {
        Err(WorldLintError::Unparsed(tree.unparsed.clone()).into())
    }
}

/// Whether exclusion item `item` covers `path`: the path itself, or `prefix::*` over every
/// path under the prefix.
fn covers(item: &str, path: &str) -> bool {
    match item.strip_suffix("::*") {
        Some(prefix) => path.len() > prefix.len() + 2 && path.starts_with(prefix) && path[prefix.len()..].starts_with("::"),
        None => item == path,
    }
}

/// Returns the universe minus the exclusions, plus the extra rows; and the exclusion items that cover
/// nothing (stale: the export is gone, or the item is misspelt).
pub(crate) fn apply(universe: &Universe, exclusions: &[Exclusion], sources: &Sources) -> (Vec<Entry>, Vec<String>) {
    // A group without its reason excludes nothing (a reason per item is the review).
    let reasoned = |g: &&Exclusion| !g.reason.trim().is_empty();
    let items: Vec<&str> = exclusions.iter().filter(reasoned).flat_map(|g| g.items.iter().map(String::as_str)).collect();
    let unreasoned = exclusions
        .iter()
        .filter(|g| !reasoned(g))
        .flat_map(|g| g.items.iter().map(|i| format!("{i} (its group gives no reason)")));
    let mut used: BTreeSet<&str> = BTreeSet::new();
    let mut out = BTreeMap::new();
    for c in &universe.candidates {
        let hit: Vec<&str> = items.iter().copied().filter(|i| covers(i, &c.path)).collect();
        if hit.is_empty() {
            out.insert(
                c.path.clone(),
                Entry {
                    path: c.path.clone(),
                    reason: reason_for(sources, &c.path),
                    allow_invalid: c.allow_invalid,
                },
            );
        }
        used.extend(hit);
    }
    for r in &sources.extra {
        out.insert(
            r.path.clone(),
            Entry {
                path: r.path.clone(),
                reason: r.reason.clone(),
                allow_invalid: true,
            },
        );
    }
    let stale = items.into_iter().filter(|i| !used.contains(i)).map(str::to_owned).chain(unreasoned).collect();
    (out.into_values().collect(), stale)
}

fn reason_for(sources: &Sources, path: &str) -> String {
    sources
        .reasons
        .iter()
        .filter(|r| path.starts_with(&r.prefix))
        .max_by_key(|r| r.prefix.len())
        .map_or_else(|| sources.default_reason.clone(), |r| r.reason.clone())
}

/// Renders the list as `clippy.toml`, one entry a line.
pub(crate) fn render(entries: &[Entry], inputs: &[String], target: &str) -> String {
    let mut s = String::new();
    s.push_str("# The world-lint deny-list: every function and method the\n");
    s.push_str("# inputs below export that makes a system call. GENERATED by `cargo xtask world-lint --regen` from\n");
    s.push_str("# xtask/world-lint/sources.yaml minus the reviewed exclusions of xtask/world-lint/exclusions.yaml;\n");
    s.push_str("# `cargo xtask world-lint` regenerates it and fails on any difference. Do not edit.\n");
    s.push_str(&format!("# Target: {target}. Inputs: {}.\n", inputs.join("; ")));
    s.push_str("# An entry with `allow-invalid` may not exist in a consumer's build (a crate feature it leaves off).\n");
    s.push_str("disallowed-methods = [\n");
    for e in entries {
        let reason = e.reason.replace('\\', "\\\\").replace('"', "\\\"");
        if e.allow_invalid {
            s.push_str(&format!("    {{ path = \"{}\", reason = \"{reason}\", allow-invalid = true }},\n", e.path));
        } else {
            s.push_str(&format!("    {{ path = \"{}\", reason = \"{reason}\" }},\n", e.path));
        }
    }
    s.push_str("]\n");
    s
}

/// Returns the paths a `clippy.toml`'s `disallowed-methods` lists (one entry a line, as `render` and
/// cleantest's snippets write them).
pub(crate) fn listed_paths(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter_map(|l| {
            let rest = &l[l.find("path = \"")? + 8..];
            Some(rest[..rest.find('"')?].to_owned())
        })
        .collect()
}

/// Runs the regenerate-and-diff check: the lines only the shipped list has, and the lines only the
/// regenerated one has.
pub(crate) fn diff(shipped: &str, regenerated: &str) -> Vec<String> {
    let a: BTreeSet<&str> = shipped.lines().collect();
    let b: BTreeSet<&str> = regenerated.lines().collect();
    let mut out: Vec<String> = a.difference(&b).map(|l| format!("- {l}")).collect();
    out.extend(b.difference(&a).map(|l| format!("+ {l}")));
    out
}
