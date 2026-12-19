//! The cleantest names a program uses: scenario keys and operators in its YAML, and items of the
//! cleantest crates' public API in its Rust.

use std::{collections::BTreeSet, fs, path::Path};

use super::measure::code;
use crate::{error::Error, readme_sync};

/// Names of the standard library that cleantest's API also uses; a block's use of one is not a
/// cleantest term.
const SHARED: [&str; 26] = [
    "Vec",
    "String",
    "new",
    "len",
    "iter",
    "into_iter",
    "map",
    "filter_map",
    "collect",
    "unwrap",
    "default",
    "from",
    "into",
    "to_string",
    "as_bytes",
    "is_empty",
    "get",
    "push",
    "contains",
    "clone",
    "ok",
    "err",
    "Some",
    "None",
    "Ok",
    "Err",
];

/// The cleantest names a block can use.
pub(crate) struct Vocabulary {
    keys: BTreeSet<String>,
    items: BTreeSet<String>,
}

impl Vocabulary {
    /// Reads the scenario keys from the runner's key lists, the items from the cleantest crates'
    /// API snapshots, and leaves out names the sample crate also defines (its builders' `build`).
    pub(crate) fn load(root: &Path) -> Result<Self, Error> {
        let keys_rs = root.join("crates/cleantest/src/scenario/keys.rs");
        let text = fs::read_to_string(&keys_rs).map_err(Error::io(&keys_rs))?;
        let mut keys: BTreeSet<String> = BTreeSet::new();
        for l in text.lines().filter(|l| l.contains("_KEYS: &[&str] = &[") || l.contains("_KEYS: [&str;")) {
            keys.extend(l.split('"').skip(1).step_by(2).map(str::to_owned));
        }
        keys.extend(["expect", "expect_error", "out", "as", "await", "given", "state", "checks", "types", "sut", "steps"].map(str::to_owned));
        let mut items = BTreeSet::new();
        for c in ["cleantest", "cleantest-contract"] {
            let p = root.join(format!("crates/{c}/public-api.txt"));
            let api = fs::read_to_string(&p).map_err(Error::io(&p))?;
            for l in api.lines() {
                if let Some(name) = l
                    .split_once("fn ")
                    .map(|(_, r)| r)
                    .or_else(|| ["struct ", "enum ", "trait ", "macro "].iter().find_map(|k| l.split_once(k).map(|(_, r)| r)))
                {
                    let head = name.split(['(', '<', ' ']).next().unwrap_or_default();
                    if let Some(last) = head.rsplit("::").next() {
                        items.insert(last.to_owned());
                    }
                }
            }
        }
        let programs = root.join("tests/runner/fixtures/programs/src");
        let mut theirs = BTreeSet::new();
        for (_, t) in readme_sync::texts(&programs) {
            for l in t.lines() {
                // A field a test writes (`Reading { at, celsius }`) is the sample crate's name.
                if let Some(f) = l
                    .trim_start()
                    .strip_prefix("pub ")
                    .and_then(|r| r.split_once(':'))
                    .map(|(f, _)| f.trim())
                    .filter(|f| f.chars().all(|c| c.is_alphanumeric() || c == '_'))
                {
                    theirs.insert(f.to_owned());
                }
                for k in ["fn ", "struct ", "enum ", "trait ", "type "] {
                    if let Some((_, r)) = l.split_once(k) {
                        theirs.insert(r.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or_default().to_owned());
                    }
                }
            }
        }
        items.retain(|i| !theirs.contains(i) && !SHARED.contains(&i.as_str()));
        Ok(Self { keys, items })
    }

    /// Returns the cleantest names `block` uses: `key:` and `$op` in its strings, `..` as a value, and
    /// API items in its code.
    pub(crate) fn used(&self, block: &str) -> BTreeSet<String> {
        let mut out = BTreeSet::new();
        for s in strings(block) {
            for w in s.split(|c: char| !c.is_alphanumeric() && c != '_' && c != '$' && c != ':' && c != '.') {
                if let Some(k) = w.strip_suffix(':').filter(|k| self.keys.contains(*k)) {
                    out.insert(format!("{k}:"));
                } else if w.starts_with('$') && w.len() > 1 {
                    out.insert(w.trim_end_matches(':').to_owned());
                } else if w == ".." {
                    out.insert("..".to_owned());
                }
            }
        }
        let code = code(block);
        let own = defined(&code);
        for l in code.lines().filter(|l| !l.trim_start().starts_with("use ") && !l.trim_start().starts_with("//")) {
            for w in l.split(|c: char| !c.is_alphanumeric() && c != '_') {
                if self.items.contains(w) && !own.contains(w) {
                    out.insert(w.to_owned());
                }
            }
        }
        out
    }
}

/// Returns the names a block defines itself (its types, functions and enum variants): a program's own
/// `Call` variant is not cleantest's `Call`.
pub(crate) fn defined(code: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    let mut in_enum = false;
    for l in code.lines().map(str::trim) {
        if in_enum {
            if l.starts_with('}') {
                in_enum = false;
            } else if let Some(v) = l.split(|c: char| !c.is_alphanumeric() && c != '_').next().filter(|v| v.starts_with(char::is_uppercase)) {
                out.insert(v.to_owned());
            }
        }
        for k in ["fn ", "struct ", "enum ", "trait ", "type "] {
            if let Some((_, r)) = l.split_once(k) {
                out.insert(r.split(|c: char| !c.is_alphanumeric() && c != '_').next().unwrap_or_default().to_owned());
            }
        }
        if l.contains("enum ") && l.ends_with('{') {
            in_enum = true;
        }
    }
    out
}

/// The string literals of a block.
fn strings(block: &str) -> Vec<&str> {
    let mut out = vec![];
    let mut rest = block;
    while let Some(at) = rest.find('"') {
        let tail = &rest[at + 1..];
        let Some(end) = tail.find('"') else { break };
        out.push(&tail[..end]);
        rest = &tail[end + 1..];
    }
    out
}

/// Returns whether the names of a program's terms hold `used` (`expect:` is listed as `expect:`,
/// an API item as itself, a method as `.name`, a path as `Type::name`).
pub(crate) fn listed(names: &BTreeSet<String>, used: &str) -> bool {
    names.iter().any(|s| {
        let s = s.trim_start_matches("- ");
        s == used
            || s.split("::").any(|seg| seg == used)
            || used.strip_suffix(':').is_some_and(|k| s == k)
            || s.trim_start_matches('.') == used
            || s.rsplit("::").next() == Some(used)
            || s.split('/').any(|p| p == used)
            || s.trim_end_matches(':') == used.trim_end_matches(':') && used.ends_with(':') == s.ends_with(':')
    })
}
