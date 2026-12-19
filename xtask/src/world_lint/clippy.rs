//! Running clippy with the deny-list: over a SUT's production code (the lint itself), and over
//! the oracle crate that keeps only the paths clippy resolves on the target.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use serde_json::Value;

use super::{data::Sources, deny::Entry};
use crate::{
    cargo::target_dir,
    error::{Error, WorldLintError},
};

/// One diagnostic of the run.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Finding {
    pub(crate) file: String,
    pub(crate) line: u64,
    /// `clippy::disallowed_methods`, or empty for a compiler error.
    pub(crate) code: String,
    pub(crate) message: String,
}

/// What one clippy run reported.
#[derive(Debug, Default)]
pub(crate) struct Run {
    /// Calls the list denies.
    pub(crate) denied: Vec<Finding>,
    /// Diagnostics on the configuration file (an entry clippy cannot resolve), by line.
    pub(crate) on_conf: BTreeMap<u64, String>,
    /// Errors that stopped the build.
    pub(crate) errors: Vec<Finding>,
}

/// Runs `cargo clippy` on `packages` of `manifest` (all its members when empty) with the
/// `clippy.toml` in `conf_dir`, every lint off but the two the list drives and the `extra` ones
/// (each reported as denied); with every feature on when `all_features`, else the default ones.
///
/// # Errors
///
/// Returns an error when cargo cannot be started.
pub(crate) fn run(manifest: &Path, packages: &[String], conf_dir: &Path, all_features: bool, extra: &[&str], jobs: Option<u32>) -> Result<Run, Error> {
    let mut cmd = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    cmd.args(["clippy", "--offline", "--no-deps", "--message-format=json", "--manifest-path"]).arg(manifest);
    if all_features {
        cmd.arg("--all-features");
    }
    for p in packages {
        cmd.args(["-p", p]);
    }
    if let Some(j) = jobs {
        cmd.args(["-j", &j.to_string()]);
    }
    cmd.args(["--", "-A", "clippy::all", "-D", "clippy::disallowed_methods", "-D", "clippy::disallowed_types"]);
    for lint in extra {
        cmd.args(["-D", lint]);
    }
    cmd.env("CLIPPY_CONF_DIR", conf_dir);
    let out = cmd.output().map_err(|source| Error::Spawn { program: "cargo", source })?;
    let mut run = Run::default();
    let mut seen = BTreeSet::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        if v["reason"] != "compiler-message" {
            continue;
        }
        // cargo lints every path package it builds; keep the requested ones' diagnostics.
        let package = v["package_id"].as_str().unwrap_or_default();
        if !packages.is_empty() && !packages.iter().any(|p| package.contains(&format!("#{p}@")) || package.contains(&format!("/{p}#"))) {
            continue;
        }
        let m = &v["message"];
        let code = m["code"]["code"].as_str().unwrap_or_default().to_owned();
        let level = m["level"].as_str().unwrap_or_default();
        let span = m["spans"].as_array().and_then(|s| s.iter().find(|s| s["is_primary"] == true).or_else(|| s.first()));
        let file = span.and_then(|s| s["file_name"].as_str()).unwrap_or_default().to_owned();
        let line_no = span.and_then(|s| s["line_start"].as_u64()).unwrap_or(0);
        let message = m["message"].as_str().unwrap_or_default().to_owned();
        if file.ends_with("clippy.toml") {
            run.on_conf.insert(line_no, message);
        } else if code.starts_with("clippy::disallowed_") || extra.contains(&code.as_str()) {
            let f = Finding { file, line: line_no, code, message };
            if seen.insert(f.clone()) {
                run.denied.push(f);
            }
        } else if level == "error" {
            run.errors.push(Finding { file, line: line_no, code, message });
        }
    }
    if !out.status.success() && run.denied.is_empty() && run.errors.is_empty() {
        run.errors.push(Finding {
            file: String::new(),
            line: 0,
            code: String::new(),
            message: String::from_utf8_lossy(&out.stderr).into_owned(),
        });
    }
    Ok(run)
}

/// The paths the oracle dropped, each with clippy's message.
pub(crate) type Dropped = Vec<(String, String)>;

/// Returns the scratch folder under the target directory.
pub(crate) fn work_dir(root: &Path) -> PathBuf {
    target_dir(root).join("world-lint")
}

/// Runs the oracle: builds a crate that depends on every walked crate at its pin, runs clippy with
/// the candidate list, and returns the entries clippy resolves and the paths it could not, with
/// its message.
///
/// # Errors
///
/// Returns an error when the oracle crate cannot be written or does not build.
pub(crate) fn oracle(root: &Path, sources: &Sources, entries: Vec<Entry>, jobs: Option<u32>) -> Result<(Vec<Entry>, Dropped), Error> {
    let dir = work_dir(root).join("oracle");
    let conf = dir.join("conf");
    fs::create_dir_all(dir.join("src")).map_err(Error::io(&dir))?;
    fs::create_dir_all(&conf).map_err(Error::io(&conf))?;
    let mut manifest = String::from("[package]\nname = \"world-lint-oracle\"\nversion = \"0.0.0\"\nedition = \"2024\"\npublish = false\n\n[workspace]\n\n[dependencies]\n");
    let mut lib = String::from("//! Loads every walked crate, so clippy resolves the candidate paths.\n");
    for c in &sources.crates {
        let features = c.features.iter().map(|f| format!("\"{f}\"")).collect::<Vec<_>>().join(", ");
        manifest.push_str(&format!("{} = {{ version = \"={}\", features = [{features}] }}\n", c.name, c.version));
        lib.push_str(&format!("use {} as _;\n", c.name.replace('-', "_")));
    }
    write(&dir.join("Cargo.toml"), &manifest)?;
    write(&dir.join("src/lib.rs"), &lib)?;
    // One entry a line, no `allow-invalid`, so clippy names every path it cannot resolve.
    let mut text = String::from("disallowed-methods = [\n");
    let mut at_line = BTreeMap::new();
    for (i, e) in entries.iter().enumerate() {
        text.push_str(&format!("    {{ path = \"{}\" }},\n", e.path));
        at_line.insert(i as u64 + 2, e.path.clone());
    }
    text.push_str("]\n");
    write(&conf.join("clippy.toml"), &text)?;
    let run = run(&dir.join("Cargo.toml"), &[], &conf, false, &[], jobs)?;
    if let Some(e) = run.errors.first() {
        return Err(WorldLintError::OracleBuild(e.message.clone()).into());
    }
    let dropped: BTreeMap<String, String> = run.on_conf.iter().filter_map(|(line, msg)| Some((at_line.get(line)?.clone(), msg.clone()))).collect();
    let kept = entries.into_iter().filter(|e| !dropped.contains_key(&e.path)).collect();
    Ok((kept, dropped.into_iter().collect()))
}

fn write(path: &Path, text: &str) -> Result<(), Error> {
    if fs::read_to_string(path).ok().as_deref() == Some(text) {
        return Ok(());
    }
    fs::write(path, text).map_err(Error::io(path))
}
