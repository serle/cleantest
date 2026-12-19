//! The programs' mechanical measures.

use std::{
    io::Write,
    path::Path,
    process::{Command, Stdio},
};

use crate::error::Error;

/// Returns the block's items other than its `use` lines, each as its lines (a doc comment and
/// attributes with the item they belong to).
pub(crate) fn items(block: &str) -> Vec<String> {
    block
        .split("\n\n")
        .map(|chunk| chunk.lines().filter(|l| !l.starts_with("use ")).map(|l| format!("{l}\n")).collect::<String>())
        .filter(|s| !s.trim().is_empty())
        .collect()
}

/// Counts the non-blank, non-comment lines of the block as rustfmt formats it.
pub(crate) fn lines(root: &Path, block: &str) -> Result<usize, Error> {
    let mut child = Command::new("rustfmt")
        .args(["--edition", "2024", "--emit", "stdout", "--config-path"])
        .arg(root.join("rustfmt.toml"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|source| Error::Spawn { program: "rustfmt", source })?;
    child.stdin.take().map(|mut s| s.write_all(block.as_bytes()));
    let out = child.wait_with_output().map_err(|source| Error::Spawn { program: "rustfmt", source })?;
    let text = if out.status.success() {
        String::from_utf8_lossy(&out.stdout).into_owned()
    } else {
        block.to_owned()
    };
    Ok(count(&text))
}

/// Counts the non-blank lines that are not comments.
pub(crate) fn count(text: &str) -> usize {
    text.lines().filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with("//")).count()
}

/// Returns the block's code with its string literals blanked, so YAML is not read as Rust.
pub(crate) fn code(block: &str) -> String {
    let mut out = String::new();
    let mut rest = block;
    while let Some(at) = rest.find('"') {
        let raw = rest[..at].ends_with('r');
        out.push_str(&rest[..at]);
        let tail = &rest[at + 1..];
        let end = if raw {
            tail.find('"')
        } else {
            tail.char_indices().find(|&(i, c)| c == '"' && !tail[..i].ends_with('\\')).map(|(i, _)| i)
        };
        let Some(end) = end else { break };
        out.push_str("\"\"");
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Counts the `::<` outside strings.
pub(crate) fn turbofish(block: &str) -> usize {
    code(block).matches("::<").count()
}

/// Returns the parameters the reader must ignore: `_` or `_name` in a function's or a closure's parameters.
pub(crate) fn ignored(block: &str) -> usize {
    let code = code(block);
    let mut n = 0;
    for l in code.lines() {
        let params = if let Some(i) = l.find("fn ") {
            l[i..].split_once('(').and_then(|(_, r)| r.split_once(')')).map(|(p, _)| p.to_owned())
        } else {
            l.split_once('|').and_then(|(_, r)| r.split_once('|')).map(|(p, _)| p.to_owned())
        };
        n += params.map_or(0, |p| p.split(',').filter(|a| a.trim().starts_with('_')).count());
    }
    n
}

/// Counts the calls that register something before the test can run.
pub(crate) fn registrations(block: &str) -> usize {
    let code = code(block);
    ["register(", "submit!", "matchers_of"].iter().map(|r| code.matches(r).count()).sum()
}
