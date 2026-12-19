//! `cargo xtask must-fail`: every way a test could pass without checking anything fails when
//! planted.
//!
//! `xtask/must-fail/shapes.yaml` lists those shapes, and for each what plants it: tests of the
//! runner binary that make the mistake and assert its failure, or a plant of the lane's own (a
//! scenario file added after the binary was built). The lane fails on a shape nothing plants or
//! listed twice, a named test that is not in the binary or does not pass, and a plant that
//! passes.

mod plant;
#[cfg(test)]
mod tests;

use std::{collections::BTreeSet, path::Path, process::Command};

use serde::Deserialize;

use self::plant::Outcome;
use crate::{error::Error, files};

/// A way to pass without checking, and what plants it.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    /// The mistake, in a few words.
    pub(crate) shape: String,
    /// Tests of the runner binary that make it and assert the failure it gets.
    #[serde(default)]
    pub(crate) tests: Vec<String>,
    /// A plant of the lane's own.
    #[serde(default)]
    pub(crate) plant: Option<String>,
}

/// The runner binary every planted test is in.
const BINARY: &str = "runner-tests::runner";

/// Runs `cargo xtask must-fail`.
///
/// # Errors
///
/// Returns [`Error::MustFail`] with the number of problems, or the error of reading the shapes or
/// of running the tests.
pub(crate) fn run(root: &Path, jobs: Option<u32>) -> Result<(), Error> {
    let entries: Vec<Entry> = files::yaml(&root.join("xtask/must-fail/shapes.yaml"))?;
    let mut problems = repeated(&entries);
    let tests: BTreeSet<&str> = entries.iter().flat_map(|e| e.tests.iter().map(String::as_str)).collect();
    let passed = if tests.is_empty() { BTreeSet::new() } else { run_tests(root, &tests, jobs)? };
    for e in &entries {
        let line = match (&e.plant, e.tests.is_empty()) {
            (Some(p), _) => match plant::run(root, p, jobs)? {
                Outcome::Caught(how) => format!("planted {}  [{how}]", e.shape),
                Outcome::Missed(why) => {
                    problems.push(format!("{}: the plant `{p}` {why}", e.shape));
                    continue;
                }
            },
            (None, true) => {
                problems.push(format!("{}: no test or plant", e.shape));
                continue;
            }
            (None, false) => {
                let missing: Vec<&String> = e.tests.iter().filter(|t| !passed.contains(t.as_str())).collect();
                if !missing.is_empty() {
                    problems.push(format!("{}: not run or not passing: {}", e.shape, missing.iter().map(|t| t.as_str()).collect::<Vec<_>>().join(", ")));
                    continue;
                }
                format!("planted {}  [{}]", e.shape, e.tests.join(", "))
            }
        };
        println!("{line}");
    }
    for p in &problems {
        println!("FAIL    {p}");
    }
    println!("must-fail: {} shapes, {} problem(s)", entries.len(), problems.len());
    if problems.is_empty() { Ok(()) } else { Err(Error::MustFail(problems.len())) }
}

/// Returns one problem per shape listed more than once, and one when the list is empty.
pub(crate) fn repeated(entries: &[Entry]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut problems: Vec<String> = entries.iter().filter(|e| !seen.insert(&e.shape)).map(|e| format!("{}: listed twice", e.shape)).collect();
    if entries.is_empty() {
        problems.push("shapes.yaml lists no shape".to_owned());
    }
    problems
}

/// Runs the named tests of the runner binary; returns those that passed.
fn run_tests(root: &Path, tests: &BTreeSet<&str>, jobs: Option<u32>) -> Result<BTreeSet<String>, Error> {
    let filter = tests.iter().map(|t| format!("test(={t})")).collect::<Vec<_>>().join(" | ");
    let mut cmd = Command::new("cargo");
    cmd.args(["nextest", "run", "-p", "runner-tests", "--no-fail-fast", "--status-level", "pass", "--final-status-level", "none", "-E"])
        .arg(format!("binary_id({BINARY}) & ({filter})"))
        .current_dir(root);
    if let Some(j) = jobs {
        cmd.env("CARGO_BUILD_JOBS", j.to_string());
    }
    let out = cmd.output().map_err(|source| Error::Spawn { program: "cargo", source })?;
    let text = String::from_utf8_lossy(&out.stderr).into_owned() + &String::from_utf8_lossy(&out.stdout);
    Ok(passed(&text))
}

/// Returns the tests nextest's output reports as passed.
pub(crate) fn passed(text: &str) -> BTreeSet<String> {
    text.lines()
        .filter(|l| l.trim_start().starts_with("PASS ["))
        .filter_map(|l| l.split_once(&format!("{BINARY} ")).map(|(_, t)| t.trim().to_owned()))
        .collect()
}
