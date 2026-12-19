//! The lane's own plants: mistakes a test cannot make on itself.

use std::{fs, path::Path, process::Command};

use crate::error::Error;

const DIR: &str = "tests/runner/runner-tests/tests/scenarios/watchlist";
const FROM: &str = "full_refuses.yaml";
const ADDED: &str = "zz_planted_after_build.yaml";
const TESTS: &str = "test(/^seven_programs::p2_watchlist::watchlist::/)";

/// How a plant ended.
#[derive(Debug)]
pub(crate) enum Outcome {
    /// The mistake was caught, as the run showed.
    Caught(String),
    /// The mistake went unnoticed, or the plant could not run: how.
    Missed(String),
}

/// Runs plant `name`.
pub(crate) fn run(root: &Path, name: &str, jobs: Option<u32>) -> Result<Outcome, Error> {
    match name {
        "added-file" => added_file(root, jobs),
        other => Ok(Outcome::Missed(format!("is not a plant this lane knows (`{other}`)"))),
    }
}

/// Removes the planted file however the plant ends.
struct Planted<'a>(&'a Path);

impl Drop for Planted<'_> {
    fn drop(&mut self) {
        // Drop cannot fail the lane; a file left behind would fail the next run, so say so.
        if let Err(e) = fs::remove_file(self.0) {
            eprintln!("must-fail: could not remove the planted {}: {e}", self.0.display());
        }
    }
}

/// A scenario file added after the binary was built: the stamped tests of its directory fail
/// naming it, and the next run, rebuilt, passes with the file's own test.
fn added_file(root: &Path, jobs: Option<u32>) -> Result<Outcome, Error> {
    let dir = root.join(DIR);
    let added = dir.join(ADDED);
    // The binary is built first, without the file.
    let (ok, _) = nextest(root, jobs)?;
    if !ok {
        return Ok(Outcome::Missed("could not run: the directory's tests fail before the file is added".into()));
    }
    fs::copy(dir.join(FROM), &added).map_err(Error::io(&added))?;
    let guard = Planted(&added);
    let (ok, first) = nextest(root, jobs)?;
    if ok || !first.contains(ADDED) {
        return Ok(Outcome::Missed(format!("passed, or failed without naming {ADDED}, on the run after the file was added")));
    }
    let (ok, second) = nextest(root, jobs)?;
    let stamped = format!("watchlist::{}", ADDED.trim_end_matches(".yaml"));
    if !ok || !second.contains(&stamped) {
        return Ok(Outcome::Missed(format!("did not pass with the file's own test ({stamped}) on the rebuilt run")));
    }
    drop(guard);
    let (ok, _) = nextest(root, jobs)?;
    if !ok {
        return Ok(Outcome::Missed("failed after the file was removed".into()));
    }
    Ok(Outcome::Caught(format!(
        "the run after adding {ADDED} failed naming it; the rebuilt run passed with its test; removed, the run passed"
    )))
}

fn nextest(root: &Path, jobs: Option<u32>) -> Result<(bool, String), Error> {
    let mut cmd = Command::new("cargo");
    cmd.args(["nextest", "run", "-p", "runner-tests", "--no-fail-fast", "--status-level", "all", "-E", TESTS])
        .current_dir(root);
    if let Some(j) = jobs {
        cmd.env("CARGO_BUILD_JOBS", j.to_string());
    }
    let out = cmd.output().map_err(|source| Error::Spawn { program: "cargo", source })?;
    Ok((out.status.success(), String::from_utf8_lossy(&out.stderr).into_owned() + &String::from_utf8_lossy(&out.stdout)))
}
