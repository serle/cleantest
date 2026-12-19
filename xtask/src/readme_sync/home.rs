//! Where a file a page shows lives: its path from the repository's root.

use std::{
    fs,
    path::{Path, PathBuf},
};

/// Where the pages' paths resolve: the repository.
pub(crate) struct Homes {
    root: PathBuf,
}

impl Homes {
    /// Reads paths from the repository at `root`.
    pub(crate) fn new(root: &Path) -> Self {
        Self { root: root.to_owned() }
    }

    /// Returns the file or directory a page cites as `rel`, if it exists.
    pub(crate) fn resolve(&self, rel: &str) -> Option<PathBuf> {
        let path = self.root.join(rel.trim_end_matches('/'));
        path.exists().then_some(path)
    }

    /// The repository's root.
    pub(crate) fn root(&self) -> &Path {
        &self.root
    }
}

/// Returns the text of `path`, a file, or every `.rs` file under it when it is a directory (a file
/// split by concept), each as (path, text).
pub(crate) fn texts(path: &Path) -> Vec<(PathBuf, String)> {
    if path.is_file() {
        return fs::read_to_string(path).map(|t| vec![(path.to_owned(), t)]).unwrap_or_default();
    }
    let mut out = vec![];
    let mut dirs = vec![path.to_owned()];
    while let Some(d) = dirs.pop() {
        let Ok(rd) = fs::read_dir(&d) else { continue };
        for e in rd.filter_map(Result::ok) {
            let p = e.path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|x| x == "rs")
                && let Ok(t) = fs::read_to_string(&p)
            {
                out.push((p, t));
            }
        }
    }
    out.sort();
    out
}

/// Returns the line (1-based) at which `block`'s lines start as a run of `text`'s lines, if they do.
pub(crate) fn run_of_lines(text: &str, block: &str) -> Option<usize> {
    let have: Vec<&str> = text.split_inclusive('\n').collect();
    let want: Vec<&str> = block.split_inclusive('\n').collect();
    if want.is_empty() {
        return None;
    }
    (0..=have.len().checked_sub(want.len())?).find(|&i| have[i..i + want.len()] == want[..]).map(|i| i + 1)
}
