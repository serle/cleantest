//! `cargo xtask goldens` and `cargo xtask bless goldens`: every golden report, byte for byte,
//! and every quote of one in the README and the guide.
//!
//! The runner binary's `goldens` module runs each golden case in a child test, captures what
//! it printed, and compares it with `tests/goldens/<name>.txt`; blessing writes the captures
//! instead (`CLEANTEST_GOLDENS=write`), for review in the diff.
//!
//! A golden report names the line of `goldens.rs` that failed, and the pages quote
//! those reports, so an edit of `goldens.rs` moves the lines it quotes. The quotes are
//! re-derived from the captures rather than the locations normalised away, so a quote stays a
//! real run's output. Once the captures pass, each `text` block of a page
//! that quotes a golden (it holds the golden's `thread 'goldens::<name>'` or
//! `---- goldens::<name> (` line) is held to that golden's capture on every line naming a
//! `goldens.rs` location: blessing rewrites a stale line from the capture, and the plain lane
//! fails naming each.

#[cfg(test)]
mod tests;

use std::{collections::BTreeMap, fs, path::Path, process::Command};

use crate::{error::Error, readme_sync};

const FILTER: &str = "binary_id(runner-tests::runner) & test(=goldens::every_golden_prints_its_capture)";

/// Where the captures live, under the workspace root.
const CAPTURES: &str = "tests/runner/runner-tests/tests/goldens";

/// Runs the goldens and checks every quote of them, or (`bless`) writes their captures and
/// rewrites every stale quote.
///
/// # Errors
///
/// Returns [`Error::LaneFailed`] when a golden differs from its capture, [`Error::CommandFailed`]
/// naming each stale quote (without `bless`), or an error when a file cannot be read or written.
pub(crate) fn run(root: &Path, bless: bool, jobs: Option<u32>) -> Result<(), Error> {
    let mut cmd = Command::new("cargo");
    cmd.args(["nextest", "run", "-p", "runner-tests", "--no-fail-fast", "-E", FILTER]).current_dir(root);
    if bless {
        cmd.env("CLEANTEST_GOLDENS", "write");
    }
    if let Some(j) = jobs {
        cmd.env("CARGO_BUILD_JOBS", j.to_string());
    }
    let lane = if bless { "bless goldens" } else { "goldens" };
    println!("xtask {lane}: cargo nextest run -p runner-tests -E '{FILTER}'");
    let status = cmd.status().map_err(|source| Error::Spawn { program: "cargo", source })?;
    if !status.success() {
        return Err(Error::LaneFailed { lane, status });
    }
    let captures = captures(&root.join(CAPTURES))?;
    let mut stale: Vec<String> = Vec::new();
    for page in readme_sync::pages(root)? {
        let found = requote(&page.text, &captures);
        if bless && !found.stale.is_empty() {
            let path = root.join(&page.name);
            fs::write(&path, &found.text).map_err(Error::io(&path))?;
        }
        stale.extend(found.stale.into_iter().map(|s| format!("{}:{s}", page.name)));
    }
    if bless {
        println!("xtask {lane}: {} quote(s) rewritten from the captures", stale.len());
        for s in &stale {
            println!("  {s}");
        }
        return Ok(());
    }
    if stale.is_empty() {
        println!("xtask {lane}: every quote of a golden is its capture");
        return Ok(());
    }
    Err(Error::CommandFailed {
        command: "cargo xtask goldens: the pages' quotes of the captures".to_owned(),
        stderr: format!("{} stale quote(s); `cargo xtask bless goldens` rewrites them:\n  {}", stale.len(), stale.join("\n  ")),
    })
}

/// Returns every capture, by golden name.
fn captures(dir: &Path) -> Result<BTreeMap<String, String>, Error> {
    let mut out = BTreeMap::new();
    for e in fs::read_dir(dir).map_err(Error::io(dir))?.flatten() {
        let path = e.path();
        if path.extension().is_some_and(|x| x == "txt")
            && let Some(name) = path.file_stem().and_then(|s| s.to_str())
        {
            out.insert(name.to_owned(), fs::read_to_string(&path).map_err(Error::io(&path))?);
        }
    }
    Ok(out)
}

/// A document with its quotes of the goldens re-derived, and each line that changed.
#[derive(Debug, PartialEq, Eq)]
struct Requoted {
    /// The document with every stale line taken from its capture.
    text: String,
    /// One per stale line: its number, the quote and the capture's line.
    stale: Vec<String>,
}

/// Re-derives each quote of a golden in `doc` from its capture: in a `text` block naming a
/// golden, every line naming a `goldens.rs` location takes the capture's line of the same shape.
fn requote(doc: &str, captures: &BTreeMap<String, String>) -> Requoted {
    let mut lines: Vec<String> = doc.split('\n').map(str::to_owned).collect();
    let mut stale = Vec::new();
    let mut at = 0;
    while at < lines.len() {
        if lines[at] != "```text" {
            at += 1;
            continue;
        }
        let from = at + 1;
        let to = lines[from..].iter().position(|l| l.starts_with("```")).map_or(lines.len(), |n| from + n);
        let quoted = lines[from..to].iter().find_map(|l| golden_named(l)).and_then(|name| captures.get(name).map(|c| (name.to_owned(), c)));
        if let Some((name, capture)) = quoted {
            for (n, line) in lines.iter_mut().enumerate().take(to).skip(from) {
                if !line.contains("goldens.rs:") {
                    continue;
                }
                let shape = located(line);
                if let Some(fresh) = capture.lines().find(|c| located(c) == shape)
                    && fresh != line
                {
                    stale.push(format!("{}: quotes `{line}`; the capture of goldens::{name} says `{fresh}`", n + 1));
                    fresh.clone_into(line);
                }
            }
        }
        at = to + 1;
    }
    Requoted { text: lines.join("\n"), stale }
}

/// Returns the golden a report line names: `thread 'goldens::<name>' failed at …` or
/// `---- goldens::<name> (…) ----`.
fn golden_named(line: &str) -> Option<&str> {
    let rest = line.strip_prefix("thread 'goldens::").or_else(|| line.strip_prefix("---- goldens::"))?;
    rest.find(['\'', ' ']).map(|end| &rest[..end])
}

/// Returns `line` with every `goldens.rs:<line>[:<column>]` written `goldens.rs:#`: two lines of
/// one shape differ only in where in `goldens.rs` they point.
fn located(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(at) = rest.find("goldens.rs:") {
        let (head, tail) = rest.split_at(at + "goldens.rs:".len());
        out.push_str(head);
        out.push('#');
        let mut after = tail.trim_start_matches(|c: char| c.is_ascii_digit());
        if let Some(column) = after.strip_prefix(':')
            && column.starts_with(|c: char| c.is_ascii_digit())
        {
            after = column.trim_start_matches(|c: char| c.is_ascii_digit());
        }
        rest = after;
    }
    out.push_str(rest);
    out
}
