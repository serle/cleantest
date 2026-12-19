//! Source labels: the text of the expression a chain checks, read from the test's file.

use core::panic::Location;
use std::{fs, path::Path};

use crate::support::manifest_dir;

/// The label of the check called at `at`: the text of its argument, read from the test's
/// source (`expect(&quote.bid)` is `quote.bid`), runs of whitespace as one space.
///
/// The exact-callee rule: the text at `at` must be the call itself, a path ending
/// in the check's name (`expect`, `cleantest::expect`, `s.expect`'s `expect`,
/// `expect_eventually`) and its `(`; the argument
/// is read token by token (strings, chars and comments skipped, so `m[")"]` is one argument).
/// Anything else (a macro that wraps the call, an alias, a call through a closure), a source that cannot
/// be read, and Miri (whose isolation forbids reading files) give `file:line:col`.
pub(crate) fn source_label(at: &Location<'_>) -> String {
    source_label_of(at, 0)
}

/// [`source_label`], labelling the argument after the first `skip` (`expect_eventually(&clock,
/// probe)` labels the probe).
pub(crate) fn source_label_of(at: &Location<'_>, skip: usize) -> String {
    let fallback = || format!("{}:{}:{}", at.file(), at.line(), at.column());
    if cfg!(miri) {
        return fallback();
    }
    let file = Path::new(at.file());
    let Some(text) = manifest_dir().ancestors().map(|d| d.join(file)).find(|p| p.is_file()).and_then(|p| fs::read_to_string(p).ok()) else {
        return fallback();
    };
    let mut rest = String::new();
    for (i, l) in text.lines().skip(at.line() as usize - 1).take(60).enumerate() {
        if i == 0 {
            rest.extend(l.chars().skip(at.column() as usize - 1));
        } else {
            rest.push('\n');
            rest.push_str(l);
        }
    }
    label_at(&rest, skip).unwrap_or_else(fallback)
}

/// The names a labelled call is spelt with (a free function, a path to it, or `s.`'s method).
pub(super) const CALLEES: [&str; 3] = ["expect", "expect_eventually", "expect_consistently"];

/// The label of the call that `text` starts with, by the exact-callee rule.
pub(super) fn label_at(text: &str, skip: usize) -> Option<String> {
    let b = text.as_bytes();
    let ident = |i: usize| -> usize {
        let mut j = i;
        while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
            j += 1;
        }
        j
    };
    // The callee: `ident(::ident)*` ending in a check's name, an optional turbofish, then `(`.
    let mut i = ident(0);
    if i == 0 || b[0].is_ascii_digit() {
        return None;
    }
    let mut last = &text[..i];
    while text[i..].starts_with("::") {
        if text[i + 2..].starts_with('<') {
            i = skip_group(text, i + 2)?;
            break;
        }
        let j = ident(i + 2);
        if j == i + 2 {
            return None;
        }
        last = &text[i + 2..j];
        i = j;
    }
    if !CALLEES.contains(&last) {
        return None;
    }
    let i = i + text[i..].len() - text[i..].trim_start().len();
    if !text[i..].starts_with('(') {
        return None;
    }
    let mut args = vec![];
    let mut start = i + 1;
    let mut j = i + 1;
    let mut depth = 0usize;
    loop {
        let c = *b.get(j)?;
        match c {
            b'"' => j = skip_str(text, j)?,
            b'r' | b'b' if (j == 0 || !(b[j - 1].is_ascii_alphanumeric() || b[j - 1] == b'_')) && raw_or_byte_str(text, j).is_some() => {
                j = raw_or_byte_str(text, j)?;
            }
            b'\'' => j = skip_char(text, j),
            b'/' if b.get(j + 1) == Some(&b'/') => j = text[j..].find('\n').map_or(b.len(), |n| j + n),
            b'/' if b.get(j + 1) == Some(&b'*') => j = text[j + 2..].find("*/").map(|n| j + 2 + n + 2)?,
            b'(' | b'[' | b'{' => {
                depth += 1;
                j += 1;
            }
            b')' | b']' | b'}' if depth == 0 => {
                args.push(&text[start..j]);
                break;
            }
            b')' | b']' | b'}' => {
                depth -= 1;
                j += 1;
            }
            b',' if depth == 0 => {
                args.push(&text[start..j]);
                j += 1;
                start = j;
            }
            _ => j += 1,
        }
    }
    let arg = args.get(skip)?.split_whitespace().collect::<Vec<_>>().join(" ");
    let arg = arg.trim().trim_start_matches('&').trim_start_matches("mut ").trim();
    (!arg.is_empty()).then(|| arg.to_owned())
}

/// Past the `<…>` group starting at `i`.
pub(super) fn skip_group(text: &str, i: usize) -> Option<usize> {
    let mut depth = 0;
    for (k, c) in text[i..].char_indices() {
        match c {
            '<' => depth += 1,
            '>' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i + k + 1);
                }
            }
            _ => {}
        }
    }
    None
}

/// Past the string literal whose `"` is at `i`.
pub(super) fn skip_str(text: &str, i: usize) -> Option<usize> {
    let b = text.as_bytes();
    let mut j = i + 1;
    while j < b.len() {
        match b[j] {
            b'\\' => j += 2,
            b'"' => return Some(j + 1),
            _ => j += 1,
        }
    }
    None
}

/// Past a raw string (`r"…"`, `r#"…"#`) or byte string (`b"…"`, `br"…"`) at `i`, if there is one.
pub(super) fn raw_or_byte_str(text: &str, i: usize) -> Option<usize> {
    let t = &text[i..];
    let t2 = t.strip_prefix('b').unwrap_or(t);
    if let Some(r) = t2.strip_prefix('r') {
        let hashes = r.len() - r.trim_start_matches('#').len();
        let body = r[hashes..].strip_prefix('"')?;
        let close = format!("\"{}", "#".repeat(hashes));
        let end = body.find(&close)?;
        return Some(text.len() - body.len() + end + close.len());
    }
    if t2.len() < t.len() && t2.starts_with('"') {
        return skip_str(text, i + 1);
    }
    if t2.len() < t.len() && t2.starts_with('\'') {
        return Some(skip_char(text, i + 1));
    }
    None
}

/// Past a char literal at `i` (`'x'`, `'\n'`, `'\u{1F600}'`), or past the `'` of a lifetime.
pub(super) fn skip_char(text: &str, i: usize) -> usize {
    let rest = &text[i + 1..];
    if let Some(esc) = rest.strip_prefix('\\') {
        return esc.find('\'').map_or(i + 1, |n| i + 2 + n + 1);
    }
    let mut cs = rest.char_indices();
    match (cs.next(), cs.next()) {
        (Some(_), Some((k, '\''))) => i + 1 + k + 1,
        _ => i + 1,
    }
}
