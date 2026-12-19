//! The fixture provider's release binary links no fake: `ctquote-demo`, a production consumer of
//! libctquote, built without its crate's `sim` holds none of the symbols its simulated half
//! writes (the fakes, the handle they are given, the block and its link section).
//!
//! The counter-check: built with `sim`, the fixture's own library holds them, so the scan sees a
//! fake when there is one. (The binary built with `sim` holds none either: nothing in it reaches
//! a fake, so the linker drops them.)

use std::{
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use crate::{cargo, error::Error};

/// Words in a symbol only the crate's simulated half writes.
const FAKES: [&str; 4] = ["::sim::quote::", "cleantest_sim::provider::", "PROVIDERS", "linkme"];

/// The symbols of `path` that name a fake.
fn fake_symbols(path: &Path) -> Result<Vec<String>, Error> {
    let out = Command::new("nm")
        .args(["-C"])
        .arg(path)
        .stderr(Stdio::null())
        .output()
        .map_err(|source| Error::Spawn { program: "nm", source })?;
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| FAKES.iter().any(|f| l.contains(f)))
        .map(str::to_owned)
        .collect())
}

/// Builds `ctquote-demo` in release, with `sim` when asked, and returns the binary and the
/// fixture's library, as cargo's artifact messages name them.
fn build(root: &Path, target: &Path, sim: bool, jobs: Option<u32>) -> Result<(PathBuf, PathBuf), Error> {
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "--release", "-q", "--message-format=json", "-p", "ctquote", "--bin", "ctquote-demo"])
        .current_dir(root)
        .env("CARGO_TARGET_DIR", target)
        .stderr(Stdio::inherit());
    if sim {
        cmd.args(["--features", "sim"]);
    }
    if let Some(j) = jobs {
        cmd.args(["-j", &j.to_string()]);
    }
    println!("xtask zerocost: ctquote-demo: cargo build --release{}", if sim { " --features sim" } else { "" });
    let out = cmd.output().map_err(|source| Error::Spawn { program: "cargo", source })?;
    if !out.status.success() {
        return Err(Error::LaneFailed { lane: "zerocost", status: out.status });
    }
    let (mut bin, mut lib) = (None, None);
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(msg) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        if msg["reason"] != "compiler-artifact" || msg["target"]["name"] == "build-script-build" {
            continue;
        }
        let files = msg["filenames"].as_array().into_iter().flatten().filter_map(|f| f.as_str().map(PathBuf::from));
        match msg["target"]["name"].as_str() {
            Some("ctquote-demo") => bin = files.into_iter().next(),
            Some("ctquote") => lib = files.into_iter().find(|f| f.extension().is_some_and(|e| e == "rlib")),
            _ => {}
        }
    }
    bin.zip(lib)
        .ok_or_else(|| Error::ZeroCost(vec!["cargo named no `ctquote-demo` binary and no fixture library among its artifacts".to_owned()]))
}

/// Builds `ctquote-demo` without and with `sim`; returns what the scan refuses.
pub(crate) fn run(root: &Path, jobs: Option<u32>) -> Result<Vec<String>, Error> {
    let target = cargo::target_dir(root).join("zerocost/ctquote");
    let mut refused = Vec::new();
    let (bin, _) = build(root, &target, false, jobs)?;
    let found = fake_symbols(&bin)?;
    println!("  ctquote-demo: {} symbols of the driver's test half", found.len());
    if let Some(s) = found.first() {
        refused.push(format!("`ctquote-demo` built without `sim` holds {} symbols of the driver's test half, the first `{s}`", found.len()));
    }
    let (bin, lib) = build(root, &target, true, jobs)?;
    let (in_bin, in_lib) = (fake_symbols(&bin)?.len(), fake_symbols(&lib)?.len());
    println!("  ctquote-demo: {in_bin} symbols of the driver's test half; its library: {in_lib}");
    if in_lib == 0 {
        refused.push("the fixture's library built with `sim` holds no symbol of the driver's test half: the scan sees nothing, so it proves nothing".to_owned());
    }
    Ok(refused)
}
