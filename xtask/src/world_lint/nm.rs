//! The `nm` proof: a SUT whose graph turns on a runtime crate's kernel
//! features outside an adapter crate passes when its release binary instantiates none of the
//! crate's real I/O and timer entry points.
//!
//! The binary is built in release (`cargo build --release -p <sut> --bin <bin>`, its path read
//! from cargo's JSON messages) and read with `nm -C --defined-only`. A statically linked Rust
//! binary defines every function it calls, generic or not, so an entry point it reaches is a
//! defined symbol. Demangled names differ by mangling scheme (`tokio::time::sleep::sleep` under
//! both, `<tokio::net::tcp::stream::TcpStream>::connect<&str>` under v0), so `<` and `>` are
//! dropped before an entry point is looked for in a name.

use std::{collections::BTreeSet, env, path::Path, process::Command};

use serde_json::Value;

use crate::error::Error;

/// Returns the entry points of `entry_points` the release binary `bin` of `sut` defines, each
/// with the first symbol naming it.
///
/// # Errors
///
/// Returns an error when cargo or `nm` cannot be run or fails, or cargo builds no such binary.
pub(crate) fn proof(manifest: &Path, sut: &str, bin: &str, entry_points: &[String], jobs: Option<u32>) -> Result<Vec<String>, Error> {
    let exe = build(manifest, sut, bin, jobs)?;
    let out = Command::new("nm")
        .args(["-C", "--defined-only"])
        .arg(&exe)
        .output()
        .map_err(|source| Error::Spawn { program: "nm", source })?;
    if !out.status.success() {
        return Err(Error::command("nm", &["-C", "--defined-only", exe.as_str()], &out.stderr));
    }
    Ok(hits(&String::from_utf8_lossy(&out.stdout), entry_points))
}

/// Returns each entry point some symbol of the `nm -C` listing `symbols` names, with that symbol.
pub(crate) fn hits(symbols: &str, entry_points: &[String]) -> Vec<String> {
    let names: Vec<String> = symbols.lines().filter_map(|l| l.splitn(3, ' ').nth(2)).map(|n| n.replace(['<', '>'], "")).collect();
    let mut found = BTreeSet::new();
    for e in entry_points {
        if let Some(n) = names.iter().find(|n| n.contains(e.as_str())) {
            found.insert(format!("`{e}` (`{n}`)"));
        }
    }
    found.into_iter().collect()
}

/// Builds the release binary and returns its path.
fn build(manifest: &Path, sut: &str, bin: &str, jobs: Option<u32>) -> Result<String, Error> {
    let mut cmd = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.args([
        "build",
        "--offline",
        // The graph the lockfile records, never one resolved from the registry cache.
        "--locked",
        "--release",
        "--message-format",
        "json-render-diagnostics",
        "-p",
        sut,
        "--bin",
        bin,
        "--manifest-path",
    ])
    .arg(manifest);
    if let Some(j) = jobs {
        cmd.args(["-j", &j.to_string()]);
    }
    let out = cmd.output().map_err(|source| Error::Spawn { program: "cargo", source })?;
    if !out.status.success() {
        return Err(Error::command("cargo", &["build", "--release", "-p", sut, "--bin", bin], &out.stderr));
    }
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|m| m["reason"] == "compiler-artifact" && m["target"]["name"] == bin && m["executable"].is_string())
        .and_then(|m| m["executable"].as_str().map(str::to_owned))
        .ok_or_else(|| Error::CommandFailed {
            command: format!("cargo build --release -p {sut} --bin {bin}"),
            stderr: "cargo built no executable of that name".to_owned(),
        })
}
