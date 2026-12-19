//! Long actuals: laying out a report line, and the size hint.

use crate::value::{
    Canon,
    engine::{variant_key, variant_v},
    parse_size, show_v, to_yaml, yaml_text,
};

// The markers a difference line carries around its actual value, laid out by [`lay_out`] when
// the report is written.
/// Opens a difference line's actual value.
pub(super) const ACT_OPEN: char = '\u{1e}';
/// Separates the value's parts: its one-line form, its long form's header, its block form.
pub(super) const ACT_SEP: char = '\u{1d}';
/// Separates the lines of the value's block form.
pub(super) const ACT_ITEM: char = '\u{1c}';
/// Closes the actual value.
pub(super) const ACT_CLOSE: char = '\u{1f}';

/// The widest a report line is kept inline, indentation included.
pub(crate) const REPORT_WIDTH: usize = 100;

/// The actual value of a difference line: `got <a>` on one line, or (a list or map) `got:` and
/// an indented YAML block when the line would be too wide or the value holds lists or maps.
pub(crate) fn act(a: &Canon) -> String {
    match a {
        // Leading or trailing whitespace is quoted on both sides, as the expected side is.
        Canon::Str(t) | Canon::Text(t, _) if t.trim() != t && !t.contains('\n') => act_with(a, &yaml_text(&to_yaml(a)), ""),
        _ => act_with(a, &a.to_string(), ""),
    }
}

/// Where a second line of a difference starts its `got`, under the first line's `expected`.
pub(super) const ALIGN: char = '\u{1a}';

/// Two multi-line texts that differ, compared line by line: the first line that differs,
/// its first differing column, and the two lines one above the other. `None` unless both are
/// text and one holds a line break.
pub(super) fn lines_diff(prefix: &str, w: &Canon, a: &Canon) -> Option<String> {
    let (wt, at) = (w.text()?, a.text()?);
    if wt == at || !(wt.contains('\n') || at.contains('\n')) {
        return None;
    }
    let (wl, al): (Vec<&str>, Vec<&str>) = (wt.split('\n').collect(), at.split('\n').collect());
    let i = (0..wl.len().max(al.len())).find(|&i| wl.get(i) != al.get(i))?;
    let show = |l: Option<&&str>| l.map_or_else(|| "(no such line)".to_owned(), |l| format!("{l:?}"));
    let col = match (wl.get(i), al.get(i)) {
        (Some(x), Some(y)) => x.chars().zip(y.chars()).take_while(|(p, q)| p == q).count() + 1,
        _ => 1,
    };
    let lines = if wl.len() == al.len() {
        format!("{}", wl.len())
    } else {
        format!("{} expected, {} got", wl.len(), al.len())
    };
    // `ALIGN` becomes the spaces that put `got` under `expected` (see `compare`'s `diff`).
    Some(format!(
        "line {} of {lines}, column {col}: expected {prefix}{}\n{ALIGN}got      {}{}",
        i + 1,
        show(wl.get(i)),
        " ".repeat(prefix.len()),
        show(al.get(i))
    ))
}

/// An expected value as a report line shows it: an enum variant in Rust's form
/// (`Listed { strike: 1 }`, as its YAML twin `{ Listed: { strike: 1 } }` is shown), else its
/// YAML form.
pub(crate) fn show_value(v: &Canon) -> String {
    match v {
        Canon::Map(m) if is_variant(v) => variant_v(&m[0].0.to_string(), &m[0].1),
        _ => show_v(v),
    }
}

/// Whether a value is an enum variant as a report writes it: a bare capitalised word (a unit
/// variant) or a map of one capitalised key (a variant with fields or a payload).
pub(super) fn is_variant(v: &Canon) -> bool {
    match v {
        Canon::Str(s) => variant_key(s) && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_'),
        Canon::Map(m) => m.len() == 1 && variant_key(&m[0].0.to_string()),
        _ => false,
    }
}

/// The actual value of a difference line against an expected `w`: when both are enum variants,
/// the actual is spelled as the expected is, in Rust's form (`Listed { strike: 1 }`), never as
/// a YAML map beside a Rust-spelled expectation.
pub(super) fn act_vs(w: &Canon, a: &Canon) -> String {
    match a {
        Canon::Map(m) if is_variant(w) && is_variant(a) => variant_v(&m[0].0.to_string(), &m[0].1),
        // An expectation written as a size (`18m`) shows the actual as a size too, so the two
        // sides read alike: in the largest unit it is a whole number of (`expected 18m, got
        // 16777216 (16m)`; `expected 64m, got 65536 (64k)`, a unit slip shown as one), else
        // about, in the expectation's unit (`got 16777217 (about 16.0m)`).
        Canon::Int(n)
            if let Canon::Str(t) = w
                && let Some(unit) = size_unit(t) =>
        {
            let exact = unit.1.iter().find(|(k, _)| *n != 0 && n % k == 0);
            match (exact, unit.0) {
                (Some((k, sfx)), _) => format!("{} ({}{sfx})", act(a), n / k),
                (None, (k, sfx)) if n % k == 0 => format!("{} ({}{sfx})", act(a), n / k),
                (None, (k, sfx)) => format!("{} (about {:.1}{sfx})", act(a), *n as f64 / k as f64),
            }
        }
        _ => act(a),
    }
}

/// A unit of size: its multiplier and its spelling.
type SizeUnit = (i128, &'static str);
const SHORT: [SizeUnit; 4] = [(1 << 40, "t"), (1 << 30, "g"), (1 << 20, "m"), (1 << 10, "k")];
const LONG: [SizeUnit; 4] = [(1 << 40, "TiB"), (1 << 30, "GiB"), (1 << 20, "MiB"), (1 << 10, "KiB")];

/// The unit of a size expectation (`18m`, `18MiB`), and every unit in its spelling, largest first.
pub(super) fn size_unit(t: &str) -> Option<(SizeUnit, &'static [SizeUnit])> {
    parse_size(t)?;
    let units = if t.trim().ends_with("iB") { &LONG } else { &SHORT };
    let unit = units.iter().find(|(_, spelling)| t.trim().ends_with(spelling))?;
    Some((*unit, units))
}

/// [`act`] with its own one-line form and long-form header: `got 3 ([…])` / `got 3 items:`.
pub(super) fn act_with(a: &Canon, short: &str, header: &str) -> String {
    let nested = |v: &Canon| matches!(v, Canon::List(_) | Canon::Map(_));
    let (force, block): (bool, Vec<String>) = match a {
        Canon::List(l) => (l.len() > 1 && l.iter().any(nested), l.iter().map(|v| format!("- {}", show_v(v))).collect()),
        Canon::Map(m) => (
            m.len() > 1 && m.iter().any(|(_, v)| nested(v)),
            m.iter().map(|(k, v)| format!("{}: {}", show_v(k), show_v(v))).collect(),
        ),
        // A scalar stays on its line: a block of one value reads no better.
        _ => return short.to_owned(),
    };
    format!(
        "{ACT_OPEN}{}{short}{ACT_SEP}{header}{ACT_SEP}{}{ACT_CLOSE}",
        if force { 'L' } else { 'S' },
        block.join(&ACT_ITEM.to_string())
    )
}

/// A difference line as the report prints it at `indent`: its actual inline when the line fits
/// [`REPORT_WIDTH`] and the value is flat (a list or map of two or more items, one of them a
/// list or map, is not); otherwise the line ends at `got:` (what followed the value moves
/// before `, got`) and the value follows as a YAML block, four spaces deeper, one item per
/// line in flow style.
pub(crate) fn lay_out(line: &str, indent: usize) -> String {
    let pad = " ".repeat(indent);
    // A two-line difference (two lines of a multi-line text) puts `got` under `expected`, as
    // the report finally prints the first line.
    if let Some((first, rest)) = line.split_once(ALIGN) {
        let first = format!("{pad}{first}");
        let at = first.rfind(" expected ").map_or(0, |i| i + 1);
        return format!("{first}{}{rest}", " ".repeat(at));
    }
    let (Some(o), Some(c)) = (line.find(ACT_OPEN), line.find(ACT_CLOSE)) else {
        return format!("{pad}{line}");
    };
    let (prefix, inner, suffix) = (&line[..o], &line[o + ACT_OPEN.len_utf8()..c], plain(&line[c + ACT_CLOSE.len_utf8()..]));
    let force = inner.starts_with('L');
    let mut parts = inner[1..].split(ACT_SEP);
    let (short, header, block) = (parts.next().unwrap_or(""), parts.next().unwrap_or(""), parts.next().unwrap_or(""));
    let one = format!("{prefix}{short}{suffix}");
    if !force && indent + one.chars().count() <= REPORT_WIDTH {
        return format!("{pad}{one}");
    }
    let deep = " ".repeat(indent + 4);
    // What followed the value moves before `, got`, so the line ends at `got:`.
    let p = prefix.trim_end();
    let mut out = match p.rfind(", ") {
        Some(i) if p.ends_with("got") && !p[i + 2..].contains(',') => format!("{pad}{}{suffix}{}{header}:", &p[..i], &p[i..]),
        _ => format!("{pad}{p}{header}{suffix}:"),
    };
    for item in block.split(ACT_ITEM) {
        out.push('\n');
        out.push_str(&deep);
        out.push_str(item);
    }
    out
}

/// A line with every actual in its one-line form (a message that is not a report line).
pub(crate) fn plain(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let (Some(o), Some(c)) = (rest.find(ACT_OPEN), rest.find(ACT_CLOSE)) {
        out.push_str(&rest[..o]);
        let inner = &rest[o + ACT_OPEN.len_utf8() + 1..c];
        out.push_str(inner.split(ACT_SEP).next().unwrap_or(""));
        rest = &rest[c + ACT_CLOSE.len_utf8()..];
    }
    out.push_str(rest);
    out
}
