//! The duration, size and integer grammar; the operators; value paths; operands and `$ref`s.

use core::fmt::Write as _;

use cleantest_contract::{__private, Matcher};
/// The duration grammar, the one rule for every key and operand that takes a duration
/// (expectations, `advance:`, `within:`, `during:`, `every:`), and for a type's own config read
/// through `#[serde(with = "cleantest_contract::duration")]`: one source,
/// `cleantest_contract::duration`.
pub(crate) use cleantest_contract::{__private::parse_duration, duration::show as show_duration};
use serde_yaml_ng::Value as Y;

use crate::{
    error::Error,
    value::{
        Canon, compare,
        compare::{join, printable, spaced_hex},
        from_yaml, show_value, v_eq, yaml_text,
    },
};

/// A size with a unit, or a negative one (a difference of sizes): `4k`, `-2MiB`. `m` is never
/// minutes (`min`).
pub(crate) fn parse_size(s: &str) -> Option<i128> {
    let s = s.trim();
    let (sign, size) = s.strip_prefix('-').map_or((1, s), |size| (-1, size));
    size.ends_with(|c: char| c.is_ascii_alphabetic())
        .then(|| __private::parse_size(size))
        .flatten()
        .map(|n| sign * i128::from(n))
}

/// An integer written in a string, the quoted-integer rule: decimal of any width up
/// to 128 bits, with an optional `-`, `0x…` or `0b…`, `_` between digits; or a size (`4k`, `4KiB`).
/// Exact: `"340282366920938463463374607431768211455"` is `u128::MAX`.
pub(crate) fn parse_int(s: &str) -> Option<Canon> {
    let t: String = s.trim().chars().filter(|c| *c != '_').collect();
    let (neg, body) = match t.strip_prefix('-') {
        Some(b) => (true, b),
        None => (false, t.as_str()),
    };
    let mag = if let Some(h) = body.strip_prefix("0x") {
        u128::from_str_radix(h, 16).ok()?
    } else if let Some(b) = body.strip_prefix("0b") {
        u128::from_str_radix(b, 2).ok()?
    } else if !body.is_empty() && body.bytes().all(|b| b.is_ascii_digit()) {
        body.parse::<u128>().ok()?
    } else {
        return parse_size(s).map(Canon::Int);
    };
    if neg {
        if mag == 1u128 << 127 {
            Some(Canon::Int(i128::MIN))
        } else {
            i128::try_from(mag).ok().map(|m| Canon::Int(-m))
        }
    } else {
        Some(Canon::uint(mag))
    }
}

/// What a comparison can see besides the two values: names bound by `as:` (and read by
/// `s.get`), the whole current report (for a `$ref` that is a path into it), and the custom
/// matchers the type registered for `$satisfies`.
pub(crate) struct Ctx<'a> {
    pub(crate) names: &'a [(String, Canon)],
    pub(crate) root: Option<&'a Canon>,
    pub(crate) matchers: &'a [&'static dyn Matcher],
}
impl Ctx<'_> {
    pub(crate) const EMPTY: Ctx<'static> = Ctx {
        names: &[],
        root: None,
        matchers: &[],
    };
}

/// The operators there are, in the order an unknown one lists them. The names are googletest's
/// where googletest has one.
pub(crate) const OPERATORS: &[&str] = &[
    "$eq",
    "$ne",
    "$lt",
    "$le",
    "$gt",
    "$ge",
    "$near",
    "$one_of",
    "$none_of",
    "$matches_regex",
    "$contains_substring",
    "$starts_with",
    "$ends_with",
    "$contains",
    "$superset_of",
    "$subset_of",
    "$unordered_elements_are",
    "$each",
    "$len",
    "$char_count",
    "$is_empty",
    "$is_sorted",
    "$all_unique",
    "$hex",
    "$type",
    "$variant",
    "$some",
    "$is_nan",
    "$is_finite",
    "$not",
    "$any_of",
    "$all_of",
    "$anything",
    "$absent",
    "$satisfies",
    "$ref",
];

/// Names that are not operators, with the operator to write: googletest's name where it has one.
pub(super) const RENAMED: &[(&str, &str)] = &[
    ("$empty", "$is_empty"),
    ("$nan", "$is_nan"),
    ("$finite", "$is_finite"),
    ("$any", "$any_of"),
    ("$all", "$all_of"),
    ("$sorted", "$is_sorted"),
    ("$unique", "$all_unique"),
];

/// The text for a name that is not an operator.
pub(super) fn renamed(key: &str, new: &str) -> String {
    match key {
        "$any" => "`$any` is not an operator; write `$any_of: [..]` (one of these matches) or `$anything: true` (any value)".to_owned(),
        "$all" => "`$all` is not an operator; write `$all_of: [..]` (every one of these matches)".to_owned(),
        "$sorted" => "`$sorted` is not an operator; write `$is_sorted: true` (std's `is_sorted`: a check, not a sort)".to_owned(),
        "$unique" => "`$unique` is not an operator; write `$all_unique: true` (itertools' `all_unique`: a check, not a dedup)".to_owned(),
        _ => format!("`{key}` is not an operator; googletest's name is `{new}`"),
    }
}

/// Checks every operator a YAML expectation uses, before anything runs: an unknown or retired
/// name, or `$anything`/`$absent` with a value other than `true`, is a load error
/// naming the path and the operator to write.
///
/// # Errors
/// The first such operator, with its path.
pub(crate) fn check_operators(y: &Y, path: &str) -> Result<(), Error> {
    match y {
        Y::Mapping(m) => {
            for (k, v) in m {
                let key = k.as_str().unwrap_or_default();
                let here = join(path, &yaml_text(k));
                if key.starts_with('$') && !key.starts_with("$$") {
                    if let Some((_, new)) = RENAMED.iter().find(|(old, _)| *old == key) {
                        return Err(Error::Operator(format!("{here}: {}", renamed(key, new))));
                    }
                    if !OPERATORS.contains(&key) {
                        return Err(Error::Operator(format!("{here}: unknown operator `{key}`; expected one of {}", OPERATORS.join(", "))));
                    }
                    if matches!(key, "$anything" | "$absent") && !matches!(v, Y::Null | Y::Bool(true)) {
                        let why = if key == "$anything" {
                            "`$anything` takes no value (or `true`): it matches any value, so there is nothing to negate; a key that must be missing is `$absent`"
                        } else {
                            "`$absent` takes no value (or `true`): it says the key is missing; a key that must be present is `$anything`"
                        };
                        return Err(Error::Operator(format!("{here}: {why}, not `{}`", yaml_text(v))));
                    }
                    if key == "$ref" || key == "$satisfies" {
                        continue;
                    }
                }
                check_operators(v, &here)?;
            }
            Ok(())
        }
        Y::Sequence(s) => s.iter().enumerate().try_for_each(|(i, v)| check_operators(v, &format!("{path}[{i}]"))),
        _ => Ok(()),
    }
}

/// A value as YAML, for writing a reported value where YAML is expected (`$ref` arguments,
/// the state block) and for showing a Rust operand exactly as its YAML twin would be shown.
/// Integers stay exact: one beyond 64 bits is its decimal text (the quoted-integer rule reads
/// it back).
pub(crate) fn to_yaml(v: &Canon) -> Y {
    match v {
        Canon::Null | Canon::Unwritten(_) => Y::Null,
        Canon::Bool(b) => Y::Bool(*b),
        Canon::Int(i) => i64::try_from(*i)
            .map(|x| Y::Number(x.into()))
            .or_else(|_| u64::try_from(*i).map(|x| Y::Number(x.into())))
            .unwrap_or_else(|_| Y::String(i.to_string())),
        Canon::Big(u) => Y::String(u.to_string()),
        Canon::Float(f) => Y::Number((*f).into()),
        Canon::Str(s) | Canon::Text(s, _) => Y::String(s.clone()),
        Canon::Bytes(b) => Y::String(printable(b).map_or_else(|| spaced_hex(b), str::to_owned)),
        Canon::Dur(d) => Y::String(show_duration(*d)),
        Canon::Slot(c, n) => Y::String(format!("{c}#{n}")),
        Canon::List(l) => Y::Sequence(l.iter().map(to_yaml).collect()),
        Canon::Map(m) => Y::Mapping(m.iter().map(|(k, v)| (to_yaml(k), to_yaml(v))).collect()),
    }
}

/// A value as its YAML twin is shown on a report line; an integer is its digits at any width.
pub(crate) fn show_v(v: &Canon) -> String {
    match v {
        Canon::Int(i) => i.to_string(),
        Canon::Big(u) => u.to_string(),
        Canon::List(l) => format!("[{}]", l.iter().map(show_v).collect::<Vec<_>>().join(", ")),
        Canon::Map(m) if !m.is_empty() => format!("{{ {} }}", m.iter().map(|(k, v)| format!("{}: {}", show_v(k), show_v(v))).collect::<Vec<_>>().join(", ")),
        v => yaml_text(&to_yaml(v)),
    }
}

/// Parses a path: `a.b[2]."quoted key"`. A leading `[i]` is allowed.
pub(crate) fn parse_path(path: &str) -> Result<Vec<Seg>, Error> {
    let mut segs = vec![];
    let b = path.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'.' if !segs.is_empty() => {
                i += 1;
                if i >= b.len() || matches!(b[i], b'.' | b'[') {
                    return Err(Error::Ref(format!("`{path}`: an empty segment")));
                }
                continue;
            }
            b'[' => {
                let end = path[i..].find(']').ok_or_else(|| Error::Ref(format!("`{path}`: `[` without `]`")))? + i;
                let n = path[i + 1..end]
                    .parse()
                    .map_err(|_| format!("`{path}`: `{}` is not an index", &path[i + 1..end]))
                    .map_err(Error::Operator)?;
                segs.push(Seg::Index(n));
                i = end + 1;
                continue;
            }
            b'"' => {
                let end = path[i + 1..].find('"').ok_or_else(|| Error::Ref(format!("`{path}`: an unclosed quote")))? + i + 1;
                segs.push(Seg::Key(path[i + 1..end].to_owned()));
                i = end + 1;
                continue;
            }
            _ => {}
        }
        if i >= b.len() {
            break;
        }
        if b[i] == b'.' {
            return Err(Error::Ref(format!("`{path}`: an empty segment")));
        }
        let start = i;
        while i < b.len() && !matches!(b[i], b'.' | b'[') {
            i += 1;
        }
        let k = &path[start..i];
        if !k.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-' || c == '$') {
            return Err(Error::Ref(format!("`{path}`: `{k}` is not a bare key; quote it")));
        }
        segs.push(Seg::Key(k.to_owned()));
    }
    if segs.is_empty() {
        return Err(Error::Ref(format!("`{path}` names nothing")));
    }
    Ok(segs)
}

/// One segment of a path.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Seg {
    Key(String),
    Index(usize),
}

pub(crate) fn render_path(segs: &[Seg]) -> String {
    let mut s = String::new();
    for g in segs {
        match g {
            Seg::Key(k) if k.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-') => {
                if !s.is_empty() {
                    s.push('.');
                }
                s.push_str(k);
            }
            Seg::Key(k) => {
                if !s.is_empty() {
                    s.push('.');
                }
                let _ = write!(s, "{k:?}");
            }
            Seg::Index(n) => {
                let _ = write!(s, "[{n}]");
            }
        }
    }
    s
}

/// The value at `segs` inside `v`.
pub(crate) fn at<'v>(v: &'v Canon, segs: &[Seg]) -> Option<&'v Canon> {
    let mut cur = v;
    for g in segs {
        cur = match (g, cur) {
            (Seg::Key(k), Canon::Map(m)) => m.iter().find(|(mk, _)| mk.to_string() == *k).map(|(_, v)| v)?,
            (Seg::Index(i), Canon::List(l)) => l.get(*i)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// What a `$ref` names: a binding (`q1`, `q1.bid`), else a path into the current report.
pub(super) fn resolve(path: &str, ctx: &Ctx<'_>) -> Result<Canon, Error> {
    let segs = parse_path(path)?;
    if let Seg::Key(first) = &segs[0]
        && let Some((_, v)) = ctx.names.iter().find(|(n, _)| n == first)
    {
        return at(v, &segs[1..])
            .cloned()
            .ok_or_else(|| Error::Ref(format!("`$ref: {path}`: `{first}` has no `{}`", render_path(&segs[1..]))));
    }
    if let Some(root) = ctx.root
        && let Some(v) = at(root, &segs)
    {
        return Ok(v.clone());
    }
    let names: Vec<_> = ctx.names.iter().map(|(n, _)| n.as_str()).collect();
    Err(Error::Ref(format!(
        "`$ref: {path}` names nothing: no `as:` name `{}` (the names are: {}), and no such path in the report",
        render_path(&segs[..1]),
        names.join(", ")
    )))
}

/// An operand: a YAML literal (which may hold operators), or a typed value (a Rust operand,
/// or what a `$ref` named).
pub(super) enum Opd {
    Lit(Y),
    Val(Canon, String),
}
impl Opd {
    pub(super) fn show(&self) -> String {
        match self {
            Self::Lit(y) => yaml_text(y),
            Self::Val(v, name) if name.trim_matches('"').starts_with("__") => show_value(v),
            Self::Val(v, name) => format!("{} ({})", show_value(v), name.trim_matches('"')),
        }
    }
    /// The operand as a typed value: a literal read once, by the same reader as every literal.
    pub(super) fn value(&self) -> Canon {
        match self {
            Self::Lit(y) => from_yaml(y),
            Self::Val(v, _) => v.clone(),
        }
    }
}

pub(super) fn operand(w: &Y, ctx: &Ctx<'_>) -> Result<Opd, Error> {
    if let Y::Mapping(m) = w
        && m.len() == 1
        && let Some(r) = m.get("$ref")
    {
        let p = r.as_str().ok_or_else(|| Error::Operator("`$ref` takes a path".into()))?;
        return Ok(Opd::Val(resolve(p, ctx)?, p.to_owned()));
    }
    Ok(Opd::Lit(w.clone()))
}

/// Whether `actual` matches `want` (no report).
pub(crate) fn holds(want: &Y, actual: &Canon, ctx: &Ctx<'_>) -> bool {
    let mut d = vec![];
    compare("", want, actual, ctx, &mut d);
    d.is_empty()
}

pub(super) fn opd_holds(o: &Opd, a: &Canon, ctx: &Ctx<'_>) -> bool {
    match o {
        Opd::Lit(y) => holds(y, a, ctx),
        Opd::Val(v, _) => v_eq(v, a),
    }
}
