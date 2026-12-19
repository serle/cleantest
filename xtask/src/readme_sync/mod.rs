//! `cargo xtask readme-sync`: the README and the guide against the files they show.
//!
//! The pages are `README.md`, `docs/README.md` and every page of `docs/guide/`.
//!
//! Every block after `<!-- file: path -->` is that file byte for byte (after `lines a-b`, those
//! lines); every fence is exactly `rust`, `yaml`, `text` or `toml` at column 0; every output block
//! is what the file it names holds; every diagram fits the page; every program written for a page
//! is shown by one; every relative link leads to a file and a heading that exist, and the index
//! links every page; the guide's manifest and clippy lines are the crates'; and the figures quoted
//! from a file (`xtask/readme-sync/figures.yaml`) are that file's. A program that is no file yet
//! is listed in `xtask/readme-sync/gaps.yaml` with what it waits for, and printed, not failed; a
//! row no difference uses fails the lane.

mod blocks;
mod figures;
pub(crate) mod home;
mod links;
mod manifests;
#[cfg(test)]
mod tests;

pub(crate) use self::home::{run_of_lines, texts};

use std::{
    fs,
    path::{Path, PathBuf},
};

use serde::Deserialize;

use self::home::Homes;
use crate::{error::Error, files};

/// Where the pages' programs are tests: a folder, and how a file written for a page starts.
const PROGRAMS: [(&str, &str); 2] = [("tests/runner/runner-tests/tests", "guide_"), ("tests/runner/fixtures/desk/tests", "")];
/// The guide's folder, and the page that links its pages.
const GUIDE: &str = "docs/guide";
const INDEX: &str = "docs/README.md";

/// A page: its path from the repository's root, and its text.
#[derive(Debug, Clone)]
pub(crate) struct Page {
    pub(crate) name: String,
    pub(crate) text: String,
}

/// Returns the README, the index and the guide's pages, in order.
pub(crate) fn pages(root: &Path) -> Result<Vec<Page>, Error> {
    let guide = root.join(GUIDE);
    let mut names: Vec<String> = fs::read_dir(&guide)
        .map_err(Error::io(&guide))?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|f| f.ends_with(".md"))
        .map(|f| format!("{GUIDE}/{f}"))
        .collect();
    names.sort();
    ["README.md".to_owned(), INDEX.to_owned()]
        .into_iter()
        .chain(names)
        .map(|name| {
            let path = root.join(&name);
            let text = fs::read_to_string(&path).map_err(Error::io(&path))?;
            Ok(Page { name, text })
        })
        .collect()
}

/// The lane's options: a file to read as `README.md` instead of the workspace's.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Options {
    pub(crate) readme: Option<PathBuf>,
}

/// A program that is no file yet: its path, and what it waits for.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Gap {
    path: String,
    why: String,
}

/// What the checks found.
#[derive(Debug, Default)]
pub(crate) struct Report {
    pub(crate) problems: Vec<String>,
    pub(crate) checked: Vec<String>,
    pub(crate) shown: Vec<String>,
}

impl Report {
    fn problem(&mut self, p: String) {
        self.problems.push(p);
    }
    fn checked(&mut self, c: String) {
        self.checked.push(c);
    }
}

/// Checks `pages` against the repository at `root`.
pub(crate) fn check(root: &Path, pages: &[Page]) -> Result<Report, Error> {
    let homes = Homes::new(root);
    let mut report = Report::default();
    for page in pages {
        blocks::check(page, &homes, &mut report);
    }
    links::check(root, pages, &mut report);
    manifests::check(&homes, &mut report);
    figures::check(root, pages, &mut report)?;
    // Every program written for a page is shown.
    for (folder, start) in PROGRAMS {
        let names = fs::read_dir(root.join(folder)).into_iter().flatten();
        let mut names: Vec<String> = names.filter_map(|e| e.ok()?.file_name().into_string().ok()).collect();
        names.sort();
        for f in names.iter().filter(|f| f.starts_with(start) && f.ends_with(".rs")) {
            let path = format!("{folder}/{f}");
            if !report.shown.contains(&path) {
                report.problem(format!("{path}: a program written for a page, and no page shows it"));
            }
        }
    }
    Ok(report)
}

/// Runs `cargo xtask readme-sync`.
pub(crate) fn run(root: &Path, opts: &Options) -> Result<(), Error> {
    let mut pages = pages(root)?;
    if let Some(path) = &opts.readme {
        pages[0].text = fs::read_to_string(path).map_err(Error::io(path))?;
    }
    let report = check(root, &pages)?;
    let gaps_path = root.join("xtask/readme-sync/gaps.yaml");
    let gaps: Vec<Gap> = files::yaml(&gaps_path)?;
    let mut used = vec![false; gaps.len()];
    let mut failing = vec![];
    for c in &report.checked {
        println!("ok    {c}");
    }
    for p in &report.problems {
        match gaps.iter().position(|u| p.contains(&format!(" {}", u.path)) || p.starts_with(&u.path)) {
            Some(k) => {
                used[k] = true;
                println!("gap   {p}  [{}]", gaps[k].why);
            }
            None => failing.push(p.clone()),
        }
    }
    for (u, _) in gaps.iter().zip(&used).filter(|(_, used)| !**used) {
        failing.push(format!("{}: a row of {} no difference uses; remove it", u.path, gaps_path.display()));
    }
    for p in &failing {
        println!("FAIL  {p}");
    }
    println!(
        "readme-sync: {} block(s) and file(s) checked, {} not a file yet, {} problem(s)",
        report.checked.len(),
        used.iter().filter(|u| **u).count(),
        failing.len()
    );
    if failing.is_empty() { Ok(()) } else { Err(Error::ReadmeSync(failing.len())) }
}
