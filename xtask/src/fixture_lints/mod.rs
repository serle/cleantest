//! `cargo xtask fixture-lints`: the restriction lints run on every fixture's library.
//!
//! Clippy treats every source under the workspace's top-level `tests/` as test code, library
//! targets included, so the root `clippy.toml`'s `allow-*-in-tests = true` would switch
//! `print_stdout`, `print_stderr`, `dbg_macro` and `unwrap_used` off in a fixture's library. The
//! lane copies each fixture's configuration (the nearest `clippy.toml` above it, found as clippy
//! finds it) to the same place in a scratch workspace under `<target>/fixture-lints/`, puts a
//! probe crate there that makes each mistake once, and fails unless clippy reports every one in
//! every probe.

#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use serde_json::Value;

use crate::{cargo, error::Error, metadata};

/// The lints a probe must draw, each from one planted line of [`PROBE`].
pub(crate) const LINTS: [&str; 4] = ["clippy::print_stdout", "clippy::print_stderr", "clippy::dbg_macro", "clippy::unwrap_used"];

/// The probe's library: one mistake per lint of [`LINTS`].
const PROBE: &str =
    "//! A planted lint probe.\n\n/// Makes each mistake once.\npub fn probe(v: Option<u8>) -> u8 {\n    println!(\"probe\");\n    eprintln!(\"probe\");\n    dbg!(v);\n    v.unwrap()\n}\n";

/// The names clippy reads its configuration from, in the order it tries them.
const CONFIG_NAMES: [&str; 2] = [".clippy.toml", "clippy.toml"];

/// Plants a probe under each fixture's clippy configuration and checks every lint fires.
///
/// # Errors
///
/// Returns an error when the workspace has no fixture, the scratch workspace cannot be written,
/// clippy fails, or a probe draws fewer lints than [`LINTS`].
pub(crate) fn run(manifest_path: &Path, jobs: Option<u32>) -> Result<(), Error> {
    let meta = metadata::load(manifest_path)?;
    let root = &meta.workspace_root;
    let fixtures: Vec<PathBuf> = meta
        .packages
        .iter()
        .filter(|p| p.placement().is_some_and(|pl| pl.role == "fixture"))
        .map(|p| p.dir().strip_prefix(root).unwrap_or(p.dir()).to_owned())
        .collect();
    if fixtures.is_empty() {
        return Err(Error::FixtureLints(vec!["no package has role `fixture`, so nothing is checked".to_owned()]));
    }
    let work = cargo::target_dir(root).join("fixture-lints");
    plant(root, &work, &fixtures)?;
    let mut cmd = Command::new("cargo");
    cmd.args(["clippy", "--workspace", "--lib", "--offline", "--message-format=json"])
        .current_dir(&work)
        .env("CARGO_TARGET_DIR", work.join("target"))
        .stderr(Stdio::inherit());
    if let Some(j) = jobs {
        cmd.args(["-j", &j.to_string()]);
    }
    println!("xtask fixture-lints: cargo clippy --workspace --lib over {} probe(s)", fixtures.len());
    let out = cmd.output().map_err(|source| Error::Spawn { program: "cargo", source })?;
    if !out.status.success() {
        return Err(Error::LaneFailed {
            lane: "fixture-lints",
            status: out.status,
        });
    }
    let found = reported(&String::from_utf8_lossy(&out.stdout));
    let missing = missing(&fixtures, &found);
    for (fixture, lints) in &found {
        println!("fixture-lints: {}: {}", fixture.display(), lints.iter().cloned().collect::<Vec<_>>().join(", "));
    }
    if missing.is_empty() {
        println!("fixture-lints: {} fixture(s), every restriction lint reported in each", fixtures.len());
        Ok(())
    } else {
        Err(Error::FixtureLints(missing))
    }
}

/// Writes the scratch workspace: the root configuration, and per fixture its configuration and
/// a probe crate, each at the fixture's own path.
fn plant(root: &Path, work: &Path, fixtures: &[PathBuf]) -> Result<(), Error> {
    if work.exists() {
        fs::remove_dir_all(work).map_err(Error::io(work))?;
    }
    let members: Vec<String> = fixtures.iter().map(|f| format!("\"{}\"", f.display())).collect();
    write(&work.join("Cargo.toml"), &format!("[workspace]\nresolver = \"3\"\nmembers = [{}]\n", members.join(", ")))?;
    for fixture in fixtures {
        if let Some(config) = nearest_config(root, &root.join(fixture)) {
            let rel = config.strip_prefix(root).unwrap_or(&config);
            let to = work.join(rel);
            make_parent(&to)?;
            fs::copy(&config, &to).map_err(Error::io(&config))?;
        }
        let name = fixture.file_name().map_or_else(|| "fixture".into(), |n| n.to_string_lossy());
        let manifest = format!(
            "[package]\nname = \"probe-{name}\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[lints.clippy]\n{}\n",
            LINTS.iter().map(|l| format!("{} = \"warn\"", l.trim_start_matches("clippy::"))).collect::<Vec<_>>().join("\n")
        );
        write(&work.join(fixture).join("Cargo.toml"), &manifest)?;
        write(&work.join(fixture).join("src/lib.rs"), PROBE)?;
    }
    Ok(())
}

/// Returns the clippy configuration that applies to `dir`: the first `.clippy.toml` or
/// `clippy.toml` in it or a folder above it, up to the workspace root.
pub(crate) fn nearest_config(root: &Path, dir: &Path) -> Option<PathBuf> {
    dir.ancestors()
        .take_while(|d| d.starts_with(root))
        .find_map(|d| CONFIG_NAMES.iter().map(|n| d.join(n)).find(|p| p.is_file()))
}

/// Returns, per fixture folder, the lints clippy's JSON messages report in its probe.
pub(crate) fn reported(json: &str) -> BTreeMap<PathBuf, BTreeSet<String>> {
    let mut out: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
    for line in json.lines() {
        let Ok(msg) = serde_json::from_str::<Value>(line) else { continue };
        if msg["reason"] != "compiler-message" {
            continue;
        }
        let Some(code) = msg["message"]["code"]["code"].as_str() else { continue };
        let spans = msg["message"]["spans"].as_array().map_or(&[][..], Vec::as_slice);
        for file in spans.iter().filter(|s| s["is_primary"] == true).filter_map(|s| s["file_name"].as_str()) {
            if let Some(dir) = Path::new(file).ancestors().find(|a| a.ends_with("src")).and_then(Path::parent) {
                out.entry(dir.to_owned()).or_default().insert(code.to_owned());
            }
        }
    }
    out
}

/// Returns one finding per fixture whose probe misses a lint of [`LINTS`].
pub(crate) fn missing(fixtures: &[PathBuf], found: &BTreeMap<PathBuf, BTreeSet<String>>) -> Vec<String> {
    let none = BTreeSet::new();
    fixtures
        .iter()
        .filter_map(|f| {
            let got = found.get(f).unwrap_or(&none);
            let gone: Vec<&str> = LINTS.iter().copied().filter(|l| !got.contains(*l)).collect();
            (!gone.is_empty()).then(|| format!("{}: clippy reports no {} in the probe (an `allow-*-in-tests = true` in its clippy.toml?)", f.display(), gone.join(", ")))
        })
        .collect()
}

fn make_parent(path: &Path) -> Result<(), Error> {
    let parent = path.parent().unwrap_or(path);
    fs::create_dir_all(parent).map_err(Error::io(parent))
}

fn write(path: &Path, text: &str) -> Result<(), Error> {
    make_parent(path)?;
    fs::write(path, text).map_err(Error::io(path))
}
