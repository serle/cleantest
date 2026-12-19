//! `cargo xtask ceremony`: what a test costs to read, measured over the programs of
//! `xtask/ceremony/programs.yaml` (the seven shapes a test takes, and the guide's first).
//!
//! The lane checks that each item of a program is a run of lines of a runner file, so the program
//! measured is the program that runs; then measures:
//! - **lines**: non-blank, non-comment lines as `rustfmt` formats the program with the workspace's
//!   `rustfmt.toml`, equal to the pinned value, so a loosened pin fails;
//! - **turbofish** (`::<`), **ignored arguments** (a parameter written `_` or `_name`) and
//!   **registrations** (`register`, `submit!`, `matchers_of`): none;
//! - **terms**: the pinned count at most 10, and every cleantest name the program uses (a scenario
//!   key or operator in its YAML, an item of the cleantest crates' public API in its Rust that
//!   the sample crate and the standard library do not also name) is one of the `names` its terms
//!   are written as, so a program cannot take on a term the count leaves out.

mod measure;
#[cfg(test)]
mod tests;
mod vocabulary;

use std::{collections::BTreeSet, fs, path::Path};

use serde::Deserialize;

use crate::{error::Error, files, readme_sync};

/// The programs and their pins, under the workspace root.
const PROGRAMS: &str = "xtask/ceremony/programs.yaml";
/// How many programs the lane measures: the seven shapes and the guide's first.
const COUNT: usize = 8;
/// The most terms any one program may ask its reader to know.
const TERM_CAP: usize = 10;
/// Where the programs run.
const HOMES: [&str; 3] = [
    "tests/runner/runner-tests/tests/seven_programs",
    "tests/runner/runner-tests/tests/typestate",
    "tests/runner/runner-tests/tests/guide_first.rs",
];

/// One program and its pinned measures.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Program {
    name: String,
    /// Its lines of code, as `rustfmt` lays it out.
    lines: usize,
    /// How many cleantest terms its reader must know.
    terms: usize,
    /// The names those terms are written as.
    names: BTreeSet<String>,
    /// The program as a reader is shown it.
    #[serde(default)]
    block: Option<String>,
    /// A file that is the whole program, from the workspace root.
    #[serde(default)]
    file: Option<String>,
}

impl Program {
    /// Returns the program's text, or `None` when the row gives neither a `block` nor a `file`, or both.
    fn text(&self, root: &Path) -> Result<Option<String>, Error> {
        match (&self.block, &self.file) {
            (Some(block), None) => Ok(Some(block.clone())),
            (None, Some(file)) => {
                let path = root.join(file);
                fs::read_to_string(&path).map(Some).map_err(Error::io(&path))
            }
            _ => Ok(None),
        }
    }
}

/// Runs `cargo xtask ceremony`.
///
/// # Errors
///
/// Returns [`Error::Ceremony`] with the number of problems, or the error of reading the programs.
pub(crate) fn run(root: &Path) -> Result<(), Error> {
    let programs: Vec<Program> = files::yaml(&root.join(PROGRAMS))?;
    let vocab = vocabulary::Vocabulary::load(root)?;
    let homes = home_texts(root);
    let mut problems = vec![];
    if programs.len() != COUNT {
        problems.push(format!("{PROGRAMS} has {} programs; the lane measures {COUNT}", programs.len()));
    }
    for p in &programs {
        let Some(block) = p.text(root)? else {
            problems.push(format!("{}: give it a `block` or a `file`, one of them", p.name));
            continue;
        };
        for item in measure::items(&block) {
            if !homes.iter().any(|t| readme_sync::run_of_lines(t, &item).is_some()) {
                let first = item
                    .lines()
                    .find(|l| l.starts_with("fn ") || l.starts_with("async fn "))
                    .unwrap_or_else(|| item.lines().next().unwrap_or(""));
                problems.push(format!("{}: `{first}` is not a run of lines of any runner file", p.name));
            }
        }
        let lines = measure::lines(root, &block)?;
        let used = vocab.used(&block);
        let unlisted: Vec<String> = used.iter().filter(|u| !vocabulary::listed(&p.names, u)).map(|u| format!("`{u}`")).collect();
        println!(
            "{}: lines {lines} (pinned {}), terms pinned {} (cap {TERM_CAP}); names used: {}",
            p.name,
            p.lines,
            p.terms,
            used.iter().map(String::as_str).collect::<Vec<_>>().join(", ")
        );
        if lines != p.lines {
            problems.push(format!("{}: {lines} lines, where its pin says {}: re-pin a tightening", p.name, p.lines));
        }
        if p.terms > TERM_CAP {
            problems.push(format!("{}: {} terms, above the cap of {TERM_CAP}", p.name, p.terms));
        }
        for (what, n) in [
            ("turbofish", measure::turbofish(&block)),
            ("ignored argument(s)", measure::ignored(&block)),
            ("registration(s)", measure::registrations(&block)),
        ] {
            if n > 0 {
                problems.push(format!("{}: {n} {what}; a program has none", p.name));
            }
        }
        if !unlisted.is_empty() {
            problems.push(format!("{}: uses {} which its `names` leave out: a term the count misses", p.name, unlisted.join(", ")));
        }
    }
    for p in &problems {
        println!("FAIL  {p}");
    }
    println!("ceremony: {} programs measured, {} problem(s)", programs.len(), problems.len());
    if problems.is_empty() { Ok(()) } else { Err(Error::Ceremony(problems.len())) }
}

/// Every runner file a program may live in.
fn home_texts(root: &Path) -> Vec<String> {
    let mut out = vec![];
    for h in HOMES {
        let p = root.join(h);
        if p.is_file() {
            out.extend(fs::read_to_string(&p).ok());
        } else if let Ok(rd) = fs::read_dir(&p) {
            out.extend(rd.filter_map(|e| fs::read_to_string(e.ok()?.path()).ok()));
        }
    }
    out
}
