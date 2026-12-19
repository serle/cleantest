//! The dependency check: an allowlist that fails closed.
//!
//! `cargo tree -e normal -p <sut>` gives every production dependency of each SUT, transitively,
//! for the target, resolved for the SUT's own build. Each crate reached must be on the
//! allowlist (`allowlist.yaml`, plus the lane file's own `allow:`) with its class and reason:
//! *pure* (no system call), *call-site-denied* (its system calls are on the generated list, so
//! clippy flags each call a SUT writes), *runtime* (its runtime features allowed, its kernel
//! features held by `features.rs`) or *wrapped* (it reaches the kernel; only the world's own
//! crates, where `Host` and `SimWorld` live, may depend on it). An unlisted crate fails the lane. The walk
//! ends at a world crate (`worldports-host`, `cleantest-contract`: their dependencies are the worlds'), at an adapter
//! crate (its dependencies are its world door's), at a runtime crate (what it reaches, it
//! reaches through its features), at a proc-macro crate (it runs in the compiler, never in the
//! SUT's process) and at another SUT (scanned on its own).

use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    path::Path,
    process::Command,
};

use super::data::{Allowed, Class};
use crate::error::Error;

/// Returns the SUT's production graph as `cargo tree -e normal` prints it for the target, resolved
/// for the SUT alone (features unify only within its own build): (depth, crate name, is a
/// proc-macro) in tree order.
///
/// # Errors
///
/// Returns an error when cargo cannot be run or fails.
pub(crate) fn tree(manifest: &Path, sut: &str) -> Result<Vec<(usize, String, bool)>, Error> {
    let out = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
        .args([
            "tree",
            "--offline",
            // The graph the lockfile records, never one resolved from the registry cache.
            "--locked",
            // Every occurrence with its subtree: deduplicated, a crate first reached under a
            // world end (skipped there) would print bare `(*)` wherever a SUT reaches it again,
            // and its dependencies would never be walked.
            "--no-dedupe",
            "-e",
            "normal",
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
        return Err(Error::command("cargo", &["tree", "-p", sut], &out.stderr));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| {
            let digits = l.chars().take_while(char::is_ascii_digit).count();
            let depth = l[..digits].parse().ok()?;
            let rest = &l[digits..];
            Some((depth, rest.split_whitespace().next()?.to_owned(), rest.contains("(proc-macro)")))
        })
        .collect())
}

/// Checks one SUT's production graph (`tree`); returns one line per refused crate. The walk
/// ends at the crates `ends` names (the world's and the adapters).
pub(crate) fn check(graph: &[(usize, String, bool)], suts: &[String], ends: &[String], allow: &[Allowed]) -> Vec<String> {
    let allowed: BTreeMap<&str, &Allowed> = allow.iter().map(|a| (a.package.as_str(), a)).collect();
    let mut out = BTreeSet::new();
    // The chain from the SUT to the line, and the depth below which a subtree is skipped.
    let mut chain: Vec<String> = Vec::new();
    let mut skip_below: Option<usize> = None;
    for (depth, name, proc_macro) in graph {
        chain.truncate(*depth);
        chain.push(name.clone());
        if skip_below.is_some_and(|d| *depth > d) {
            continue;
        }
        skip_below = None;
        if *depth == 0 {
            continue;
        }
        let via = chain.join(" -> ");
        if *proc_macro || ends.contains(name) || suts.iter().any(|s| s == name) {
            skip_below = Some(*depth);
            continue;
        }
        match allowed.get(name.as_str()) {
            None => {
                out.insert(format!(
                    "`{name}` is not on the allowlist ({via}): add it to `allowlist.yaml` with its class and reason, wrap it behind a world door, or drop it"
                ));
                skip_below = Some(*depth);
            }
            Some(a) if a.class == Class::Wrapped => {
                out.insert(format!(
                    "`{name}` reaches the kernel ({via}): only the world's own crates (`Host`, `SimWorld`) may depend on it; {}",
                    a.why
                ));
                skip_below = Some(*depth);
            }
            Some(a) if a.class == Class::Runtime => skip_below = Some(*depth),
            Some(_) => {}
        }
    }
    out.into_iter().collect()
}
