//! The runtime crates' kernel features: tokio's runtime
//! is the runtime boundary, and its `net`, `fs`, `time`, `process`, `signal` (and `io-std`)
//! reach the kernel, so each is on in a SUT's graph only through an adapter crate or with an
//! `nm` proof.
//!
//! `cargo tree -e normal,features -i <crate> -p <sut>` prints, under each feature of the crate
//! that is on in the SUT's build, what turned it on: a dependent's manifest, a feature of
//! another crate (hyper-util's `client-legacy` turns on tokio's `net`), or another feature of
//! the same crate (`full`). A kernel feature passes when every chain from the SUT to it goes
//! through an adapter crate or a world crate; the first chain that does not is the refusal.

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    path::Path,
    process::Command,
};

use crate::error::Error;

/// A kernel feature on in a SUT's build outside every adapter crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reach {
    /// The feature (`net`).
    pub(crate) feature: String,
    /// The chain from the SUT that turns it on: `plant -> hyper-util feature "client-legacy" -> tokio feature "net"`.
    pub(crate) via: String,
}

/// Returns each of `package`'s kernel `features` on in `sut`'s build that some chain turns on
/// outside the crates `through` names (the adapters and the world's own).
///
/// # Errors
///
/// Returns an error when cargo cannot be run or fails.
pub(crate) fn uncovered(manifest: &Path, sut: &str, package: &str, features: &[String], through: &[String]) -> Result<Vec<Reach>, Error> {
    let out = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args([
            "tree",
            "--offline",
            // The graph the lockfile records, never one resolved from the registry cache.
            "--locked",
            "-e",
            "normal,features",
            "-i",
            package,
            "--prefix",
            "depth",
            "-f",
            "{p}",
            "--target",
            "x86_64-unknown-linux-gnu",
            "--manifest-path",
        ])
        .arg(manifest)
        .args(["-p", sut])
        .output()
        .map_err(|source| Error::Spawn { program: "cargo", source })?;
    if !out.status.success() {
        return Err(Error::command("cargo", &["tree", "-e", "normal,features", "-i", package, "-p", sut], &out.stderr));
    }
    Ok(reaches(&String::from_utf8_lossy(&out.stdout), package, features, through))
}

/// Returns the uncovered kernel features of `package` in an inverted feature tree `tree`.
pub(crate) fn reaches(tree: &str, package: &str, features: &[String], through: &[String]) -> Vec<Reach> {
    let enablers = enablers(tree);
    features
        .iter()
        .filter_map(|f| {
            let start = format!("{package} feature \"{f}\"");
            let chain = chain_from(&enablers, &start, package, through, &mut BTreeSet::new())?;
            Some(Reach {
                feature: f.clone(),
                via: chain.iter().rev().filter(|n| !n.ends_with(" feature \"default\"")).map(|n| shown(n)).collect::<Vec<_>>().join(" -> "),
            })
        })
        .collect()
}

/// Reads an inverted tree printed with `--prefix depth`: each node and what turns it on (the
/// nodes one level below it, across every place the tree prints it).
fn enablers(tree: &str) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut stack: Vec<String> = Vec::new();
    for line in tree.lines() {
        let digits = line.chars().take_while(char::is_ascii_digit).count();
        let Ok(depth) = line[..digits].parse::<usize>() else { continue };
        let node = line[digits..].trim_end_matches(" (*)").trim_end_matches(" (command-line)").to_owned();
        stack.truncate(depth);
        if let Some(parent) = stack.last() {
            out.entry(parent.clone()).or_default().insert(node.clone());
        }
        out.entry(node.clone()).or_default();
        stack.push(node);
    }
    out
}

/// Returns the first chain (from `node` up to a root) that passes no crate `through` names, or
/// `None` when every chain does. A node of `package` itself (another of its features) is never
/// a stop.
fn chain_from(enablers: &BTreeMap<String, BTreeSet<String>>, node: &str, package: &str, through: &[String], seen: &mut BTreeSet<String>) -> Option<Vec<String>> {
    let owner = node.split(' ').next().unwrap_or_default();
    if owner != package && through.iter().any(|t| t == owner) {
        return None;
    }
    if !seen.insert(node.to_owned()) {
        return None;
    }
    let up = enablers.get(node)?;
    if up.is_empty() {
        return Some(vec![node.to_owned()]);
    }
    up.iter().find_map(|e| {
        let mut chain = chain_from(enablers, e, package, through, seen)?;
        chain.insert(0, node.to_owned());
        Some(chain)
    })
}

/// A node as a refusal names it: a crate by its name, a feature as cargo writes it (a crate's
/// `default` feature is left out of the chain: it says only that the crate is a dependency).
fn shown(node: &str) -> &str {
    if node.contains(" feature \"") { node } else { node.split(' ').next().unwrap_or(node) }
}
