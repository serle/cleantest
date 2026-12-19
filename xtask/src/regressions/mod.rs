//! `cargo xtask regressions`: the regression corpus.
//!
//! Every saved failure, a `*.yaml` in a scenario directory's `regressions/`, is checked three ways:
//!
//! - it is a saved file: `type:` names its type, `meta: { found_by, signature }` says how it was
//!   found and how it fails, it has no `generate:`, and its name is the one its signature gives
//!   (`<stem>.<signature, escaped>.yaml`);
//! - it runs: its directory's `#[each_file]` function lists it as a nested module
//!   (`…::regressions::<stem>`), one test per file;
//! - it passes, under nextest's `ci` profile: a fixed bug's file is its regression test.
//!
//! Then the runner without its `generate` feature: a `generate:` file fails naming the feature
//! (the runner's own unit tests, built alone, where the feature is off).

#[cfg(test)]
mod tests;

use std::{
    fs, io,
    io::ErrorKind,
    path::{Path, PathBuf},
    process::Command,
};

use serde_yaml_ng::Value as Y;
use thiserror::Error;

use crate::error::Error;

/// The nextest filter of every regression test: the nested module `#[each_file]` writes.
const FILTER: &str = "test(/::regressions::/)";

/// Runs the lane.
pub(crate) fn run(root: &Path, jobs: Option<u32>) -> Result<(), Error> {
    let files = corpus_files(root)?;
    let mut problems = vec![];
    for f in &files {
        if let Err(e) = check_file(f) {
            problems.push(format!("{}: {e}", f.strip_prefix(root).unwrap_or(f).display()));
        }
    }
    println!("xtask regressions: {} saved files", files.len());
    let listed = list(root)?;
    for f in &files {
        let ident = ident_of(f.file_stem().and_then(|s| s.to_str()).unwrap_or_default());
        if !listed.iter().any(|t| t.ends_with(&format!("::regressions::{ident}"))) {
            problems.push(format!(
                "{}: no test runs it (its directory has no `#[each_file]` function)",
                f.strip_prefix(root).unwrap_or(f).display()
            ));
        }
    }
    if listed.len() != files.len() {
        problems.push(format!("{} regression tests for {} saved files", listed.len(), files.len()));
    }
    if !problems.is_empty() {
        for p in &problems {
            println!("  {p}");
        }
        return Err(Error::Regressions(problems.len()));
    }
    let threads = jobs.map(|j| j.to_string());
    let mut args = vec!["nextest", "run", "--workspace", "--profile", "ci", "-E", FILTER];
    if let Some(t) = &threads {
        args.extend(["--test-threads", t]);
    }
    cargo(root, &args, jobs)?;
    // Built alone, the runner has its default features: `generate` off, so the test is compiled.
    generate_off(root, jobs)?;
    println!("xtask regressions: every saved file is well formed, runs, and passes; without `generate`, a generated file names the feature");
    Ok(())
}

fn cargo(root: &Path, args: &[&str], jobs: Option<u32>) -> Result<(), Error> {
    println!("xtask regressions: cargo {}", args.join(" "));
    let mut cmd = Command::new("cargo");
    cmd.args(args).current_dir(root);
    if let Some(j) = jobs {
        cmd.env("CARGO_BUILD_JOBS", j.to_string());
    }
    let status = cmd.status().map_err(|source| Error::Spawn { program: "cargo", source })?;
    if status.success() { Ok(()) } else { Err(Error::LaneFailed { lane: "regressions", status }) }
}

/// The runner's unit test of a `generate:` file without the feature, which exists only when the
/// feature is off: it must run, and pass.
fn generate_off(root: &Path, jobs: Option<u32>) -> Result<(), Error> {
    let args = ["test", "-p", "cleantest", "--lib", "--", "--exact", "tests::generate_needs_the_feature"];
    println!("xtask regressions: cargo {}", args.join(" "));
    let mut cmd = Command::new("cargo");
    cmd.args(args).current_dir(root);
    if let Some(j) = jobs {
        cmd.env("CARGO_BUILD_JOBS", j.to_string());
    }
    let out = cmd.output().map_err(|source| Error::Spawn { program: "cargo", source })?;
    let text = String::from_utf8_lossy(&out.stdout);
    print!("{text}");
    if !out.status.success() {
        return Err(Error::LaneFailed {
            lane: "regressions",
            status: out.status,
        });
    }
    if text.contains("test result: ok. 1 passed") { Ok(()) } else { Err(Error::GenerateTestNotRun) }
}

/// Returns the regression tests nextest lists.
fn list(root: &Path) -> Result<Vec<String>, Error> {
    let out = Command::new("cargo")
        .args(["nextest", "list", "--workspace", "-E", FILTER, "-T", "oneline"])
        .current_dir(root)
        .output()
        .map_err(|source| Error::Spawn { program: "cargo", source })?;
    if !out.status.success() {
        return Err(Error::LaneFailed {
            lane: "regressions",
            status: out.status,
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.split_whitespace().nth(1)).map(str::to_owned).collect())
}

/// Returns every `*.yaml` under a `regressions/` directory of a crate's tests or of the
/// workspace's `tests/` tree.
///
/// # Errors
///
/// Returns an error when `crates/`, a directory under a crate's `tests/`, or one under the
/// workspace's `tests/` cannot be read: a corpus read short would pass with files unchecked.
fn corpus_files(root: &Path) -> Result<Vec<PathBuf>, Error> {
    let mut out = vec![];
    let crates = root.join("crates");
    for c in fs::read_dir(&crates).map_err(Error::io(&crates))? {
        let c = c.map_err(Error::io(&crates))?;
        walk(&c.path().join("tests"), false, &mut out)?;
    }
    walk(&root.join("tests"), false, &mut out)?;
    out.sort();
    Ok(out)
}

/// Collects the regression files under `dir`; a crate with no `tests/` has none.
fn walk(dir: &Path, in_regressions: bool, out: &mut Vec<PathBuf>) -> Result<(), Error> {
    let rd = match fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(Error::io(dir)(e)),
    };
    for e in rd {
        let p = e.map_err(Error::io(dir))?.path();
        if p.is_dir() {
            walk(&p, p.file_name().is_some_and(|n| n == "regressions"), out)?;
        } else if in_regressions && p.extension().is_some_and(|x| x == "yaml") {
            out.push(p);
        }
    }
    Ok(())
}

/// Why a saved failure is not a well-formed, well-named saved file.
#[derive(Debug, Error)]
enum SavedFileError {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Yaml(#[from] serde_yaml_ng::Error),
    #[error("no `type:` naming the type that failed")]
    NoType,
    #[error("a saved file holds its steps, not `generate:`")]
    HoldsGenerate,
    #[error("no `meta:` (`found_by`, `signature`)")]
    NoMeta,
    #[error("no `meta.found_by`")]
    NoFoundBy,
    #[error("no `meta.signature`")]
    NoSignature,
    #[error("its name is not the one its signature gives: `<stem>.{escaped}.yaml`")]
    Misnamed { escaped: String },
}

/// Checks a saved file's shape and name.
fn check_file(path: &Path) -> Result<(), SavedFileError> {
    let text = fs::read_to_string(path)?;
    check_saved(path.file_name().and_then(|n| n.to_str()).unwrap_or_default(), &text)
}

/// Checks a saved file's shape, and its name against its signature.
fn check_saved(name: &str, text: &str) -> Result<(), SavedFileError> {
    let doc: Y = serde_yaml_ng::from_str(text)?;
    if doc.get("type").and_then(Y::as_str).is_none() {
        return Err(SavedFileError::NoType);
    }
    if doc.get("generate").is_some() {
        return Err(SavedFileError::HoldsGenerate);
    }
    let meta = doc.get("meta").ok_or(SavedFileError::NoMeta)?;
    if meta.get("found_by").and_then(Y::as_str).is_none() {
        return Err(SavedFileError::NoFoundBy);
    }
    let sig = meta.get("signature").and_then(Y::as_str).ok_or(SavedFileError::NoSignature)?;
    let escaped = escape(sig);
    let base = name.strip_suffix(".yaml").unwrap_or(name);
    let fits = base.ends_with(&format!(".{escaped}")) || base.rsplit_once('_').is_some_and(|(b, n)| n.parse::<u32>().is_ok() && b.ends_with(&format!(".{escaped}")));
    if fits { Ok(()) } else { Err(SavedFileError::Misnamed { escaped }) }
}

/// The escape of a signature for a file name: lower-cased, `[]` dropped, `: `, ` @` and `/`
/// as `.`, any other character outside `[a-z0-9_.]` as `_`.
fn escape(sig: &str) -> String {
    let s = sig.to_lowercase().replace("[]", "").replace(": ", ".").replace(" @", ".").replace('/', ".");
    s.chars().map(|c| if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '.' { c } else { '_' }).collect()
}

/// A file stem as `#[each_file]` names its test: `-`, `.` and spaces as `_`, a leading digit
/// prefixed with `_`.
fn ident_of(stem: &str) -> String {
    let s: String = stem.chars().map(|c| if matches!(c, '-' | '.' | ' ') { '_' } else { c }).collect();
    if s.starts_with(|c: char| c.is_ascii_digit()) { format!("_{s}") } else { s }
}
