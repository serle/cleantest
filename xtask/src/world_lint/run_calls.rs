//! The run process's own kernel calls. The run process (`cleantest-process`'s `run`) makes its
//! calls around every world on purpose, so the lane does not lint it as it lints a SUT; it holds
//! it to a list instead. Each file of the run process names, in the lane file, every call it
//! makes to the kernel by path (`libc::…`, the crate's `kernel::…` and `sys::…` wrappers, an
//! `asm!` block), with the reason; a call no entry names fails the lane, and so does an entry
//! that names a call the file no longer makes.
//!
//! ```text
//!   run_process:
//!     dir: crates/cleantest-process/src/run
//!     calls:
//!       - { file: trap.rs, calls: [libc::sigaction, ..], why: "…" }
//! ```
//!
//! A call is found by its path: a function brought into scope by name and called bare is not
//! seen. The run process's code calls each by its path, which its own review keeps.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use serde::Deserialize;

use crate::error::Error;

/// The run process's folder and the calls each of its files makes.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunProcess {
    /// The run process's source folder, from the workspace root.
    pub(crate) dir: PathBuf,
    pub(crate) calls: Vec<RunCalls>,
}

/// One file's kernel calls, with the reason it makes them.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunCalls {
    /// The file, from the run process's folder (`trap.rs`).
    pub(crate) file: PathBuf,
    pub(crate) calls: Vec<String>,
    pub(crate) why: String,
}

/// The paths whose calls are kernel calls.
const KERNEL_PATHS: [&str; 3] = ["libc::", "kernel::", "sys::"];

/// The kernel calls `source` makes by path, its test module left out.
pub(crate) fn calls_in(source: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for line in source.lines() {
        let code = line.trim_start();
        if code.starts_with("#[cfg(test)]") {
            break;
        }
        if code.starts_with("//") {
            continue;
        }
        if code.contains("asm!(") {
            found.insert(String::from("asm!"));
        }
        for path in KERNEL_PATHS {
            let mut rest = code;
            while let Some(at) = rest.find(path) {
                // A path that continues another (`crate::kernel::`) counts; one that ends a
                // longer name (`my_libc::`) does not.
                let before = rest[..at].chars().next_back();
                let after = &rest[at + path.len()..];
                let name: String = after.chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '_').collect();
                let is_call = after[name.len()..].starts_with('(') && name.starts_with(|c: char| c.is_ascii_lowercase());
                if is_call && !before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                    found.insert(format!("{path}{name}"));
                }
                rest = &rest[at + path.len()..];
            }
        }
    }
    found
}

/// What differs between the run process's files and the list.
///
/// # Errors
///
/// When the folder or one of its files cannot be read.
pub(crate) fn problems(root: &Path, cfg: &RunProcess) -> Result<Vec<String>, Error> {
    let dir = root.join(&cfg.dir);
    let mut made: BTreeMap<PathBuf, BTreeSet<String>> = BTreeMap::new();
    for entry in fs::read_dir(&dir).map_err(Error::io(&dir))? {
        let path = entry.map_err(Error::io(&dir))?.path();
        if path.extension().is_some_and(|e| e == "rs") {
            let text = fs::read_to_string(&path).map_err(Error::io(&path))?;
            let calls = calls_in(&text);
            if !calls.is_empty() {
                made.insert(path.strip_prefix(&dir).unwrap_or(&path).to_path_buf(), calls);
            }
        }
    }
    Ok(compare(&made, &cfg.calls, &cfg.dir))
}

/// The calls made and not listed, and the listed calls not made.
pub(crate) fn compare(made: &BTreeMap<PathBuf, BTreeSet<String>>, listed: &[RunCalls], dir: &Path) -> Vec<String> {
    let mut problems = Vec::new();
    let mut named: BTreeMap<&Path, BTreeSet<&str>> = BTreeMap::new();
    for entry in listed {
        if entry.why.trim().is_empty() {
            problems.push(format!("run_process: `{}` gives no reason for its calls", entry.file.display()));
        }
        named.entry(&entry.file).or_default().extend(entry.calls.iter().map(String::as_str));
    }
    for (file, calls) in made {
        let listed = named.get(file.as_path());
        for call in calls {
            if !listed.is_some_and(|l| l.contains(call.as_str())) {
                problems.push(format!(
                    "{}: the run process calls `{call}`, which `run_process:` does not list for this file: name it there with the reason",
                    dir.join(file).display()
                ));
            }
        }
    }
    for (file, calls) in &named {
        let found = made.get(*file);
        for call in calls {
            if !found.is_some_and(|f| f.contains(*call)) {
                problems.push(format!(
                    "{}: `run_process:` lists `{call}`, which the file no longer calls: take it off the list",
                    dir.join(file).display()
                ));
            }
        }
    }
    problems
}
