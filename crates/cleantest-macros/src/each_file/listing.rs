//! The directory `#[each_file]` lists at build time, and the test name of each file in it.

use std::{fs::read_dir, path::Path};

use proc_macro2::Span;
use syn::Error;

pub(super) const KEYWORDS: &[&str] = &[
    "as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn", "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref", "return", "self",
    "Self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use", "where", "while", "async", "await", "dyn", "abstract", "become", "box", "do", "final", "macro", "override", "priv",
    "typeof", "unsized", "virtual", "yield", "try", "gen",
];

/// A file stem as a test name segment: `-`, `.` and spaces become `_`, and a leading digit gains
/// a leading `_`.
///
/// # Errors
///
/// A stem with a character outside `[A-Za-z0-9_. -]`, a stem that is empty or only `_`, and a
/// stem that is a Rust keyword are refused at `span`: rename the file.
pub(super) fn ident_of(stem: &str, span: Span) -> syn::Result<String> {
    let mut s = String::new();
    for ch in stem.chars() {
        match ch {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' => s.push(ch),
            '-' | '.' | ' ' => s.push('_'),
            c => return Err(Error::new(span, format!("`{stem}`: `{c}` cannot be part of a test name; rename the file"))),
        }
    }
    if s.chars().all(|c| c == '_') {
        return Err(Error::new(span, format!("`{stem}.yaml`: the stem is not a test name; rename the file")));
    }
    if s.starts_with(|c: char| c.is_ascii_digit()) {
        s.insert(0, '_');
    }
    if KEYWORDS.contains(&s.as_str()) {
        return Err(Error::new(span, format!("`{stem}`: `{s}` is a Rust keyword, so it cannot name a test; rename the file or directory")));
    }
    Ok(s)
}

/// A directory's scenario files and subdirectories, as `#[each_file]` lists it at build time.
pub(super) struct Listing {
    pub(super) files: Vec<String>,
    pub(super) dirs: Vec<(String, Listing)>,
}

/// The ending of a scenario file.
pub(super) const SCENARIO: &str = ".yaml";
/// The endings of a scenario's sidecars, which are never tests.
pub(super) const SIDECARS: &[&str] = &[".expected.yaml", ".actual.yaml"];
/// The ending refused rather than ignored, since a file with it would never run.
pub(super) const REFUSED: &str = ".yml";

/// Whether `n` names a scenario file: the stamped tests' run-time check writes the same rule
/// from these constants.
pub(super) fn is_scenario(n: &str) -> bool {
    n.ends_with(SCENARIO) && !SIDECARS.iter().any(|s| n.ends_with(s))
}

/// Lists the scenario files under `abs`, sorted, a subdirectory as its own listing.
///
/// # Errors
///
/// An unreadable directory and a `*.yml` file are errors at `span`.
pub(super) fn list(abs: &Path, rel: &str, span: Span) -> syn::Result<Listing> {
    let rd = read_dir(abs).map_err(|e| Error::new(span, format!("cannot list `{rel}`: {e}")))?;
    let mut l = Listing { files: vec![], dirs: vec![] };
    for e in rd.filter_map(Result::ok) {
        let Ok(n) = e.file_name().into_string() else { continue };
        let path = e.path();
        if path.is_dir() {
            let sub = list(&path, &format!("{rel}/{n}"), span)?;
            l.dirs.push((n, sub));
        } else if n.ends_with(REFUSED) {
            return Err(Error::new(span, format!("`{rel}/{n}`: scenario files end in `.yaml`; rename it (a `.yml` file would never run)")));
        } else if is_scenario(&n) {
            l.files.push(n);
        }
    }
    l.files.sort();
    l.dirs.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(l)
}

pub(super) fn flat(l: &Listing, prefix: &str, out: &mut Vec<String>) {
    for f in &l.files {
        out.push(format!("{prefix}{f}"));
    }
    for (d, sub) in &l.dirs {
        flat(sub, &format!("{prefix}{d}/"), out);
    }
}
