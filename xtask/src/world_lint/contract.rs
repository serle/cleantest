//! The lint over the contract crates (the lane file's `contract:`): a crate the world's contract
//! ships, which is to make no call of its own (`worldports`: `deny(unsafe_code)`, no libc),
//! linted with the deny-list like a SUT, so a call that crept into it fails the lane. The calls
//! it does make are named one by one in the lane file (`contract_calls:`, each file and call
//! with its reason); an entry that matches no call fails too, so the list never goes stale.
//!
//! A registry crate is never linted where cargo keeps it (`--no-deps` skips it, and a dependency's
//! lints are capped), so the lane copies the resolved release's source under the target directory,
//! makes the copy a workspace of its own with the workspace's `Cargo.lock`, and runs clippy over
//! it with every feature on, so a call behind a feature is linted too. A crate resolved from a
//! checkout beside this one (a path, before its release) takes its edition, version and
//! dependencies from its own workspace's manifest, so there the lane copies that workspace, with
//! its lockfile, and lints the crate inside the copy: nothing is built in the checkout.

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde_json::Value;

use super::{clippy, data, data::ContractCalls};
use crate::{error::Error, files::copy_dir};

/// Returns the folder each contract crate is copied into: one for the lane and its plants alike,
/// since cargo gives two copies of one package a single build unit, and a copy that is not the
/// last one built would read as fresh.
pub(crate) fn work_dir(root: &Path) -> PathBuf {
    clippy::work_dir(root).join("contract")
}

/// Returns one problem per denied call (or build error) in each contract crate's resolved source,
/// copied under [`work_dir`], that `allowed` does not name, and one per entry of `allowed` that
/// names no call; a crate the resolved graph `meta` does not hold is a problem too.
///
/// # Errors
///
/// Returns an error when a copy cannot be written or clippy cannot be run.
pub(crate) fn problems(root: &Path, meta: &Value, contract: &[String], allowed: &[ContractCalls], jobs: Option<u32>) -> Result<Vec<String>, Error> {
    let work = work_dir(root);
    let mut out = Vec::new();
    for name in contract {
        let Some(dir) = source_dir(meta, name) else {
            out.push(format!("{name}: not in the workspace's resolved graph"));
            continue;
        };
        let copy = copy_crate(root, &dir, &work.join(name))?;
        out.extend(unallowed(name, &lint(&copy, name, jobs)?, allowed));
    }
    for entry in allowed.iter().filter(|a| !contract.contains(&a.package)) {
        out.push(format!("`contract_calls:` names `{}`, which is no contract crate of the lane", entry.package));
    }
    Ok(out)
}

/// The print macros, which write to a standard stream (`write(2)`) as a macro, past the list of
/// methods: the contract prints nothing either.
const PRINTS: [&str; 3] = ["clippy::print_stdout", "clippy::print_stderr", "clippy::dbg_macro"];

/// A contract crate copied to be linted.
#[derive(Debug)]
pub(crate) struct Copied {
    /// The manifest clippy is run on: the crate's own, or its workspace's.
    pub(crate) manifest: PathBuf,
    /// The crate's folder in the copy.
    pub(crate) dir: PathBuf,
}

/// One thing the lint found in a contract crate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    /// The file, from the crate's folder (`src/lib.rs`).
    pub(crate) file: String,
    pub(crate) line: u64,
    /// The denied path or macro clippy names (`std::process::id`); empty for a build error.
    pub(crate) call: String,
    pub(crate) message: String,
}

/// Lints the crate `name` copied as `copy` and returns each denied call and build error.
///
/// # Errors
///
/// Returns an error when clippy cannot be run.
pub(crate) fn lint(copy: &Copied, name: &str, jobs: Option<u32>) -> Result<Vec<Found>, Error> {
    let run = clippy::run(&copy.manifest, &[name.to_owned()], &data::data_dir(), true, &PRINTS, jobs)?;
    let at = |file: &str| {
        // clippy names a file from the manifest it was run on, which is the copied workspace's
        // for a crate copied with its workspace.
        let path = Path::new(file);
        let full = match copy.manifest.parent() {
            Some(root) if path.is_relative() => root.join(path),
            _ => path.to_path_buf(),
        };
        full.strip_prefix(&copy.dir).map_or_else(|_| file.to_owned(), |f| f.display().to_string())
    };
    let mut out: Vec<Found> = run
        .errors
        .iter()
        .map(|e| Found {
            file: at(&e.file),
            line: e.line,
            call: String::new(),
            message: format!("does not build: {}", e.message),
        })
        .collect();
    out.extend(run.denied.iter().map(|f| Found {
        file: at(&f.file),
        line: f.line,
        call: f.message.split('`').nth(1).unwrap_or_default().to_owned(),
        message: f.message.clone(),
    }));
    Ok(out)
}

/// Returns one problem per finding in crate `name` that no entry of `allowed` names by its file
/// and call, and one per file and call an entry of that crate names that no finding has.
pub(crate) fn unallowed(name: &str, found: &[Found], allowed: &[ContractCalls]) -> Vec<String> {
    let entries: Vec<&ContractCalls> = allowed.iter().filter(|a| a.package == name).collect();
    let names = |a: &ContractCalls, f: &Found| !f.call.is_empty() && a.file == Path::new(&f.file) && a.calls.contains(&f.call);
    let mut out: Vec<String> = found
        .iter()
        .filter(|f| !entries.iter().any(|a| names(a, f)))
        .map(|f| {
            let why = if f.call.is_empty() { "" } else { ": the contract makes no call, the worlds do" };
            format!("{name}/{}:{}: {}{why}", f.file, f.line, f.message)
        })
        .collect();
    for a in &entries {
        if a.why.trim().is_empty() {
            out.push(format!("`contract_calls:` gives no reason for {name}/{}", a.file.display()));
        }
        for call in a.calls.iter().filter(|c| !found.iter().any(|f| a.file == Path::new(&f.file) && f.call == **c)) {
            out.push(format!("`contract_calls:` names `{call}` in {name}/{}, which the crate does not call there: drop it", a.file.display()));
        }
    }
    out
}

/// Returns the directory of the resolved package `name`.
fn source_dir(meta: &Value, name: &str) -> Option<PathBuf> {
    meta["packages"]
        .as_array()?
        .iter()
        .find(|p| p["name"] == name)
        .and_then(|p| Path::new(p["manifest_path"].as_str()?).parent().map(Path::to_path_buf))
}

/// Returns the root of the workspace the crate at `dir` inherits its manifest keys from: the
/// nearest folder above it whose manifest has a `[workspace]` table. `None` for a crate that
/// inherits nothing (a registry release, whose manifest cargo wrote out in full).
fn inherited_workspace(dir: &Path, manifest: &str) -> Option<PathBuf> {
    if !manifest.lines().any(|l| l.split('#').next().is_some_and(|code| code.contains("workspace = true"))) {
        return None;
    }
    dir.ancestors()
        .skip(1)
        .find(|d| fs::read_to_string(d.join("Cargo.toml")).is_ok_and(|t| t.lines().any(|l| l.trim() == "[workspace]")))
        .map(Path::to_path_buf)
}

/// Copies the source tree at `from` to `to`: every entry but hidden ones (a checkout's `.git`)
/// and a `target` folder.
fn copy_source(from: &Path, to: &Path) -> Result<(), Error> {
    fs::create_dir_all(to).map_err(Error::io(to))?;
    for entry in fs::read_dir(from).map_err(Error::io(from))? {
        let path = entry.map_err(Error::io(from))?.path();
        let name = path.file_name().unwrap_or_default();
        if name == "target" || name.to_string_lossy().starts_with('.') {
            continue;
        }
        let dest = to.join(name);
        if path.is_dir() {
            copy_source(&path, &dest)?;
        } else {
            fs::copy(&path, &dest).map_err(Error::io(&path))?;
        }
    }
    Ok(())
}

/// Copies the crate at `from` to `to` (replacing an older copy), makes its manifest a workspace
/// of its own, and gives it the workspace's `Cargo.lock`, so an offline build resolves the same
/// releases. A crate that inherits from a workspace is copied with that workspace, which keeps
/// its own manifest and lockfile.
///
/// # Errors
///
/// Returns [`Error::Io`] when a file cannot be read or written.
pub(crate) fn copy_crate(root: &Path, from: &Path, to: &Path) -> Result<Copied, Error> {
    if to.exists() {
        fs::remove_dir_all(to).map_err(Error::io(to))?;
    }
    let manifest = from.join("Cargo.toml");
    let text = fs::read_to_string(&manifest).map_err(Error::io(&manifest))?;
    if let Some(workspace) = inherited_workspace(from, &text)
        && let Ok(inside) = from.strip_prefix(&workspace)
    {
        copy_source(&workspace, to)?;
        return Ok(Copied {
            manifest: to.join("Cargo.toml"),
            dir: to.join(inside),
        });
    }
    copy_dir(from, to)?;
    let manifest = to.join("Cargo.toml");
    fs::write(&manifest, format!("{text}\n[workspace]\n")).map_err(Error::io(&manifest))?;
    let lock = root.join("Cargo.lock");
    fs::copy(&lock, to.join("Cargo.lock")).map_err(Error::io(&lock))?;
    Ok(Copied { manifest, dir: to.to_path_buf() })
}
