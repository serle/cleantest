//! The `none` build's sources: the fixture's modules with every `#[sut(..)]` and `#[verb]` mark
//! and every site label (`.at(sites::NAME)`) turned back into its part, written under `src/none/`.

use std::{fs, path::Path};

use crate::error::Error;

/// Writes `src/none/<path>` for every module under `src` but `main.rs`.
pub(crate) fn write_unmarked(src: &Path) -> Result<(), Error> {
    let none = src.join("none");
    visit(src, src, &none)
}

fn visit(src: &Path, dir: &Path, none: &Path) -> Result<(), Error> {
    for entry in fs::read_dir(dir).map_err(Error::io(dir))? {
        let path = entry.map_err(Error::io(dir))?.path();
        if path.is_dir() {
            if path != none {
                visit(src, &path, none)?;
            }
            continue;
        }
        let rel = path.strip_prefix(src).unwrap_or(&path);
        if rel == Path::new("main.rs") || path.extension().is_none_or(|e| e != "rs") {
            continue;
        }
        let text = fs::read_to_string(&path).map_err(Error::io(&path))?;
        let dest = none.join(rel);
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent).map_err(Error::io(parent))?;
        }
        fs::write(&dest, unlabelled(&unmarked(&text))).map_err(Error::io(&dest))?;
    }
    Ok(())
}

/// Returns `text` with each `#[sut]`, `#[sut(..)]` and `#[verb]` attribute removed, with the
/// whitespace after it.
pub(crate) fn unmarked(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = ["#[sut", "#[verb]"].iter().filter_map(|m| rest.find(m)).min() {
        out.push_str(&rest[..at]);
        let attr = &rest[at..];
        let len = if attr.starts_with("#[verb]") { "#[verb]".len() } else { attribute_len(attr) };
        // `#[sutx]` is another attribute: keep it.
        if attr[..len].starts_with("#[sut") && !matches!(attr.as_bytes().get(5), Some(b']' | b'(')) {
            out.push_str("#[sut");
            rest = &attr[5..];
            continue;
        }
        rest = attr[len..].trim_start();
    }
    out.push_str(rest);
    out
}

/// Returns `text` with each site label, `.at(sites::NAME)`, replaced by the part the site's row
/// names (`.fs()` for `quotes.save: fs.sync_all`): the call as the code without sites writes it.
/// The rows are read from the `sites!` table in `text`; a label whose row is elsewhere is left.
pub(crate) fn unlabelled(text: &str) -> String {
    let parts = site_parts(text);
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find(".at(sites::") {
        out.push_str(&rest[..at]);
        let label = &rest[at..];
        let Some(end) = label.find(')') else { break };
        let name = &label[".at(sites::".len()..end];
        match parts.iter().find(|(n, _)| n == name) {
            Some((_, part)) => {
                out.push('.');
                out.push_str(part);
                out.push_str("()");
            }
            None => out.push_str(&label[..=end]),
        }
        rest = &label[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Each row of the `sites!` tables in `text` as (its constant, its part): `quotes.save:
/// fs.sync_all` is `("SAVE", "fs")`. A point names no part, and is left out.
fn site_parts(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find("sites! {") {
        let body = &rest[start + "sites! {".len()..];
        let end = body.find('}').unwrap_or(body.len());
        for row in body[..end].split(',') {
            let Some((site, call)) = row.split_once(':') else { continue };
            let Some((part, _)) = call.trim().split_once('.') else { continue };
            let last = site.trim().rsplit('.').next().unwrap_or_default();
            out.push((last.to_ascii_uppercase(), part.to_owned()));
        }
        rest = &body[end..];
    }
    out
}

/// The length of the attribute at the start of `s`, through its closing `]`.
fn attribute_len(s: &str) -> usize {
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        match c {
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i + 1;
                }
            }
            _ => {}
        }
    }
    s.len()
}
