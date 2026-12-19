//! The one engine: equality, order and the line that says why two kinds differ.

use core::{cmp::Ordering, iter::once};

use serde_yaml_ng::Value as Y;

use crate::{
    support::short_name,
    value::{
        Canon, Ctx, act,
        compare::{hex, spaced_hex},
        from_yaml,
        grammar::{Opd, operand},
        parse_duration, parse_int, parse_size, show_v, to_yaml, yaml_text,
    },
};

/// Whether the operand `w` equals the actual `a`: the one equality both sides use.
/// Numbers compare as numbers, exactly: an integer equals a float only when the float is
/// integral and the two are the same number; a NaN equals nothing, a NaN included. A string
/// operand is read by the actual's type. Maps compare by key, in any order.
pub(crate) fn v_eq(w: &Canon, a: &Canon) -> bool {
    match (w, a) {
        (Canon::Float(x), _) | (_, Canon::Float(x)) if x.is_nan() => false,
        (Canon::Null, Canon::Null) => true,
        (Canon::Bool(x), Canon::Bool(y)) => x == y,
        (Canon::Int(_) | Canon::Big(_) | Canon::Float(_), Canon::Int(_) | Canon::Big(_) | Canon::Float(_)) => num_cmp(w, a) == Some(Ordering::Equal),
        (Canon::Str(_) | Canon::Text(..), Canon::Str(_) | Canon::Text(..)) => w.text() == a.text(),
        (Canon::Str(s), Canon::Dur(d)) => parse_duration(s).ok() == Some(*d),
        (Canon::Dur(x), Canon::Dur(y)) => x == y,
        (Canon::Str(s), Canon::Int(_) | Canon::Big(_)) => parse_int(s).is_some_and(|v| v == *a),
        (Canon::Str(s), Canon::Bytes(b)) => s.as_bytes() == b.as_slice() || s.strip_prefix("0x").is_some_and(|h| hex(b) == h.to_lowercase()),
        (Canon::Bytes(x), Canon::Bytes(y)) => x == y,
        (Canon::List(l), Canon::Bytes(b)) => l.len() == b.len() && l.iter().zip(b).all(|(x, y)| v_eq(x, &Canon::Int((*y).into()))),
        (Canon::Str(s), Canon::Slot(c, n)) => *s == format!("{c}#{n}"),
        (Canon::Slot(c, x), Canon::Slot(d, y)) => c == d && x == y,
        // A range written `a..b` against `{ start, end }`.
        (Canon::Str(s), Canon::Map(m)) if s.contains("..") => {
            let (x, y) = s.split_once("..").unwrap_or_default();
            let get = |k: &str| m.iter().find(|(mk, _)| mk.to_string() == k).map(|(_, v)| v);
            m.len() == 2 && get("start").is_some_and(|v| v_eq(&from_text(x.trim()), v)) && get("end").is_some_and(|v| v_eq(&from_text(y.trim()), v))
        }
        (Canon::List(x), Canon::List(y)) => x.len() == y.len() && x.iter().zip(y).all(|(w, a)| v_eq(w, a)),
        (Canon::Map(x), Canon::Map(y)) => x.len() == y.len() && x.iter().all(|(k, v)| y.iter().any(|(ak, av)| v_eq(k, ak) && v_eq(v, av))),
        _ => false,
    }
}

/// An operand that cannot be read as the actual's type says so, rather than comparing unequal:
/// `2m` against a duration is the grammar's error.
pub(super) fn bad_operand(w: &Canon, a: &Canon) -> Option<String> {
    match (w, a) {
        (Canon::Str(s), Canon::Dur(_)) => parse_duration(s).err().map(|e| e.to_string()),
        _ => None,
    }
}

/// A bound of a range as YAML would read it.
pub(super) fn from_text(s: &str) -> Canon {
    serde_yaml_ng::from_str::<Y>(s).map_or_else(|_| Canon::Str(s.to_owned()), |y| from_yaml(&y))
}

/// The order of the actual `a` against the operand `w`, both sides' one ordering: numbers
/// exactly (an integer against a float without rounding), durations by magnitude, strings in
/// order, a string operand read by the actual's type. `None`: not comparable, and never for
/// a value reported as text (its order is its type's).
pub(crate) fn v_ord(a: &Canon, w: &Canon) -> Option<Ordering> {
    match (a, w) {
        (Canon::Text(..), _) | (_, Canon::Text(..)) => None,
        (Canon::Dur(x), Canon::Dur(y)) => Some(x.cmp(y)),
        (Canon::Dur(x), Canon::Str(s)) => parse_duration(s).ok().map(|y| x.cmp(&y)),
        (Canon::Int(_) | Canon::Big(_), Canon::Str(s)) => parse_int(s).and_then(|y| num_cmp(a, &y)),
        (Canon::Str(x), Canon::Str(y)) => Some(x.cmp(y)),
        (Canon::Slot(c, x), Canon::Slot(d, y)) if c == d => Some(x.cmp(y)),
        _ => num_cmp(a, w),
    }
}

/// Two numbers, exactly.
pub(super) fn num_cmp(a: &Canon, b: &Canon) -> Option<Ordering> {
    match (a, b) {
        (Canon::Int(x), Canon::Int(y)) => Some(x.cmp(y)),
        (Canon::Big(x), Canon::Big(y)) => Some(x.cmp(y)),
        (Canon::Int(_), Canon::Big(_)) => Some(Ordering::Less),
        (Canon::Big(_), Canon::Int(_)) => Some(Ordering::Greater),
        (Canon::Float(x), Canon::Float(y)) => x.partial_cmp(y),
        (Canon::Float(f), i @ (Canon::Int(_) | Canon::Big(_))) => int_float(i, *f).map(Ordering::reverse),
        (i @ (Canon::Int(_) | Canon::Big(_)), Canon::Float(f)) => int_float(i, *f),
        _ => None,
    }
}

/// A string operand's text, however it was given (a literal or a typed value).
pub(super) fn a_str_operand(w: &Y, ctx: &Ctx<'_>) -> Option<String> {
    match operand(w, ctx).ok()?.value() {
        Canon::Str(s) => Some(s),
        _ => None,
    }
}

/// The line for two values that differ in kind (an int against a string, say), or for a NaN
/// expected: the same text on both sides would otherwise read as no difference.
pub(super) fn kind_line(prefix: &str, w: &Canon, a: &Canon) -> Option<String> {
    if let Canon::Float(f) = w
        && f.is_nan()
    {
        return Some(format!("expected {prefix}NaN, got {} (NaN equals nothing: use `.is_nan()`)", act(a)));
    }
    // A string of digits is how an integer wider than YAML's is written: the engine compares
    // it as a number, so the kinds agree.
    // A size (`2m`) and a duration (`250ms`) are numbers written as text, compared as numbers.
    if matches!((w, a), (Canon::Str(t), Canon::Int(_) | Canon::Big(_)) if t.parse::<i128>().is_ok() || t.parse::<u128>().is_ok() || parse_size(t).is_some())
        || matches!((w, a), (Canon::Str(t), Canon::Dur(_)) if parse_duration(t).is_ok())
    {
        return None;
    }
    // A value that reports as text (a version through `Sink::ordered`, an address through
    // `Sink::text`) equals the text it reports, and YAML reads unquoted digits as a number: the
    // two sides can print alike (`expected 10200, got 10200`), so the line says how to write it.
    if let Canon::Text(t, ty) = a
        && matches!(w, Canon::Int(_) | Canon::Big(_) | Canon::Float(_) | Canon::Bool(_))
    {
        let who = match short_name(ty) {
            "" => "the value".to_owned(),
            name => format!("`{name}`"),
        };
        return Some(format!(
            "expected {prefix}the {} {}, got the text {t:?} ({who} reports as text, and equals the text it reports; YAML reads the expectation as {}: quote it, '{t}')",
            type_of(w),
            show_v(w),
            if matches!(w, Canon::Int(_) | Canon::Big(_)) {
                "an int"
            } else if matches!(w, Canon::Float(_)) {
                "a float"
            } else {
                "a bool"
            }
        ));
    }
    // Only a string against another kind can print as the same text on both sides.
    if !matches!(w, Canon::Str(_)) && !matches!(a, Canon::Str(_)) {
        return None;
    }
    let (wt, at) = (type_of(w), type_of(a));
    let scalar = |t: &str| !matches!(t, "list" | "map" | "slot");
    if wt == at || matches!((wt, at), ("int", "float") | ("float", "int")) || !scalar(wt) || !scalar(at) {
        return None;
    }
    let text = |v: &Canon| match v {
        Canon::Str(s) => format!("{s:?}"),
        Canon::Text(..) => format!("{:?}", v.to_string()),
        v => show_v(v),
    };
    let the = |t: &str| if t == "null" { "null".to_owned() } else { format!("the {t} ") };
    let mut line = format!(
        "expected {prefix}{}{}, got {}{}",
        the(wt),
        if wt == "null" { String::new() } else { text(w) },
        the(at),
        if at == "null" { String::new() } else { text(a) }
    );
    match (w, a) {
        (_, Canon::Str(s)) if type_of(&from_yaml(&serde_yaml_ng::from_str::<Y>(s).unwrap_or(Y::Null))) == wt => {
            let reads = if wt == "null" {
                "null".to_owned()
            } else {
                format!("{} {wt}", if wt == "int" { "an" } else { "a" })
            };
            line.push_str(&format!(" (YAML reads {s} as {reads}; for the text, quote it: '{s}')"));
        }
        // A null value: the expectation that matches it is `null`, whatever its spelling.
        (Canon::Str(_), Canon::Null) => line.push_str(" (the value is null: write `null`)"),
        (Canon::Str(_), Canon::Bytes(b)) => line.push_str(&format!(" (the value is bytes: write them as {{ $hex: \"{}\" }})", spaced_hex(b))),
        (Canon::Str(_), _) => line.push_str(&format!(" (the value is {}: write it unquoted)", if at == "int" { "an int".to_owned() } else { format!("a {at}") })),
        _ => {}
    }
    Some(line)
}

/// An integer against a float, without rounding either.
#[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, clippy::float_cmp, reason = "exact: the float is integral and in range")]
pub(super) fn int_float(i: &Canon, f: f64) -> Option<Ordering> {
    if f.is_nan() {
        return None;
    }
    let fl = f.floor();
    let two127 = 2f64.powi(127);
    let o = if fl >= 2f64.powi(128) {
        Ordering::Less
    } else if fl < -two127 {
        Ordering::Greater
    } else if fl >= 0.0 {
        let u = fl as u128;
        match i {
            Canon::Int(x) if *x < 0 => Ordering::Less,
            Canon::Int(x) => (*x as u128).cmp(&u),
            Canon::Big(x) => x.cmp(&u),
            _ => return None,
        }
    } else {
        let s = fl as i128;
        match i {
            Canon::Int(x) => x.cmp(&s),
            Canon::Big(_) => Ordering::Greater,
            _ => return None,
        }
    };
    Some(if o == Ordering::Equal && f != fl { Ordering::Less } else { o })
}

/// The refusal for ordering a value reported as text: its text's order is not
/// its type's.
pub(super) fn text_order_refused(op: &str, a: &Canon, w: &Canon) -> String {
    let ty = match (a, w) {
        (Canon::Text(_, t), _) | (_, Canon::Text(_, t)) if !t.is_empty() => format!("`{}`", t.rsplit("::").next().unwrap_or(t)),
        // Reported with `out.text`: no type stands behind the text, so no Rust comparison helps.
        _ => {
            return format!(
                "{op} cannot order a value reported as text: it reports with `out.text`, so the check holds only its text, and the order of text is not the type's; report the type with `out.ordered(self)` (`Sink::ordered`) to order it by its own `PartialOrd`, or name a custom matcher (`$satisfies`)"
            );
        }
    };
    let how = if op == "$is_sorted" {
        "check the order in Rust with the type's own `PartialOrd`".to_owned()
    } else {
        format!("compare it with a value of its own type in Rust (`.{}(v)` uses its `PartialOrd`)", op.trim_start_matches('$'))
    };
    format!("{op} cannot order a value reported as text: {ty} reports as text, and the order of its text is not its own; {how}, or name a custom matcher (`$satisfies`)")
}

pub(super) fn len_of(a: &Canon) -> Option<usize> {
    match a {
        Canon::List(l) => Some(l.len()),
        Canon::Map(m) => Some(m.len()),
        Canon::Str(s) | Canon::Text(s, _) => Some(s.len()),
        Canon::Bytes(b) => Some(b.len()),
        _ => None,
    }
}

pub(super) fn type_of(a: &Canon) -> &'static str {
    match a {
        Canon::Null | Canon::Unwritten(_) => "null",
        Canon::Bool(_) => "bool",
        Canon::Int(_) | Canon::Big(_) => "int",
        Canon::Float(_) => "float",
        Canon::Str(_) | Canon::Text(..) => "string",
        Canon::Bytes(_) => "bytes",
        Canon::Dur(_) => "duration",
        Canon::Slot(..) => "slot",
        Canon::List(_) => "list",
        Canon::Map(_) => "map",
    }
}

pub(crate) fn sym(op: &str) -> &str {
    match op {
        "$lt" => "<",
        "$le" => "<=",
        "$gt" => ">",
        "$ge" => ">=",
        "$ne" => "!=",
        "$eq" => "==",
        o => o,
    }
}

pub(super) fn label(p: &str) -> String {
    if p.is_empty() { "<root>".to_owned() } else { p.to_owned() }
}

/// A matcher's text for a report: a `$ref` shown with its value.
pub(super) fn show_w(w: &Y, ctx: &Ctx<'_>) -> String {
    match operand(w, ctx) {
        Ok(o @ Opd::Val(..)) => o.show(),
        _ => shown(w, ctx),
    }
}

/// A matcher as the report writes it: a Rust operand (`{ $ref: __operandN }`) as its value.
pub(super) fn shown(w: &Y, ctx: &Ctx<'_>) -> String {
    fn inline(w: &Y, ctx: &Ctx<'_>) -> Y {
        match w {
            // `{ $eq: v }` is `v`, as the report writes an equality.
            Y::Mapping(m) if m.len() == 1 && m.contains_key("$eq") => inline(m.get("$eq").expect("invariant: the match guard checked the map holds `$eq`"), ctx),
            Y::Mapping(m) if m.len() == 1 && m.get("$ref").and_then(Y::as_str).is_some_and(|r| r.trim_matches('"').starts_with("__")) => {
                let r = m.get("$ref").and_then(Y::as_str).unwrap_or_default().trim_matches('"');
                ctx.names.iter().find(|(n, _)| n == r).map_or_else(|| w.clone(), |(_, v)| to_yaml(v))
            }
            Y::Mapping(m) => Y::Mapping(m.iter().map(|(k, v)| (k.clone(), inline(v, ctx))).collect()),
            Y::Sequence(s) => Y::Sequence(s.iter().map(|v| inline(v, ctx)).collect()),
            y => y.clone(),
        }
    }
    let w = inline(w, ctx);
    match &w {
        Y::Sequence(items) if items.iter().any(|i| in_words(i).is_some()) => {
            format!("[{}]", items.iter().map(|i| in_words(i).unwrap_or_else(|| yaml_text(i))).collect::<Vec<_>>().join(", "))
        }
        _ => in_words(&w).unwrap_or_else(|| yaml_text(&w)),
    }
}

/// Whether a map key is a variant's name (an enum reports a variant with fields as a map of
/// one key, its name, which Rust writes in `UpperCamelCase`).
pub(super) fn variant_key(k: &str) -> bool {
    k.chars().next().is_some_and(|c| c.is_ascii_uppercase())
}

/// Whether a map is the report of `Some(v)` whose `v` reports null (`Some(())`,
/// `Some(None)`): `{ Some: null }`, so it is never read as `None`.
pub(super) fn some_of_null(m: &[(Canon, Canon)]) -> bool {
    m.len() == 1 && m[0].0.to_string() == "Some" && matches!(m[0].1, Canon::Null)
}

/// An expectation in the words a report uses: an operator (`{ $some: 12.2 }` is `Some(12.2)`,
/// `{ $starts_with: x }` is `a string starting with "x"`) and a variant (`{ Ok: 7 }` is
/// `Ok(7)`), so a check written in Rust and its YAML twin read the same. `None`: a plain value
/// or map, written as YAML.
pub(super) fn in_words(w: &Y) -> Option<String> {
    let Y::Mapping(m) = w else { return None };
    let (k, v) = m.iter().next()?;
    let k = k.as_str()?;
    if m.len() != 1 {
        // Several operators on one value: each in words, joined.
        if m.keys().all(|k| k.as_str().is_some_and(|k| k.starts_with('$') && !k.starts_with("$$"))) {
            let parts: Option<Vec<String>> = m.iter().map(|(k, v)| in_words(&Y::Mapping(once((k.clone(), v.clone())).collect()))).collect();
            return parts.map(|p| p.join(" and "));
        }
        return None;
    }
    let sub = |v: &Y| in_words(v).unwrap_or_else(|| yaml_text(v));
    let list = |v: &Y| match v {
        Y::Sequence(items) => format!("[{}]", items.iter().map(|i| in_words(i).unwrap_or_else(|| yaml_text(i))).collect::<Vec<_>>().join(", ")),
        other => yaml_text(other),
    };
    let s = |v: &Y| v.as_str().map_or_else(|| yaml_text(v), |t| format!("{t:?}"));
    let on = |v: &Y| v.as_bool().unwrap_or(true);
    Some(match k {
        "$anything" => "anything".to_owned(),
        "$absent" => "absent".to_owned(),
        "$some" => format!("Some({})", sub(v)),
        "$variant" => format!("variant {}", yaml_text(v)),
        "$eq" => sub(v),
        "$ne" => format!("!= {}", sub(v)),
        "$lt" => format!("< {}", sub(v)),
        "$le" => format!("<= {}", sub(v)),
        "$gt" => format!("> {}", sub(v)),
        "$ge" => format!(">= {}", sub(v)),
        "$starts_with" => format!("a string starting with {}", s(v)),
        "$ends_with" => format!("a string ending with {}", s(v)),
        "$contains_substring" => format!("a string containing {}", s(v)),
        "$matches_regex" => format!("a string matching /{}/", v.as_str().unwrap_or_default()),
        "$len" => format!("length {}", sub(v)),
        "$char_count" => format!("char count {}", sub(v)),
        "$is_empty" => (if on(v) { "empty" } else { "not empty" }).to_owned(),
        "$is_sorted" => (if on(v) { "sorted" } else { "not sorted" }).to_owned(),
        "$all_unique" => (if on(v) { "all unique" } else { "not all unique" }).to_owned(),
        "$is_nan" => (if on(v) { "NaN" } else { "not NaN" }).to_owned(),
        "$is_finite" => (if on(v) { "a finite number" } else { "not a finite number" }).to_owned(),
        "$contains" => format!("containing {}", sub(v)),
        "$each" => format!("every item {}", sub(v)),
        "$one_of" => format!("one of {}", list(v)),
        "$none_of" => format!("none of {}", list(v)),
        "$any_of" => format!("any of {}", list(v)),
        "$all_of" => format!("all of {}", list(v)),
        "$not" => format!("not {}", sub(v)),
        "$superset_of" => format!("a superset of {}", yaml_text(v)),
        "$subset_of" => format!("a subset of {}", yaml_text(v)),
        "$unordered_elements_are" => format!("the items {} in any order", yaml_text(v)),
        "$type" => format!("type {}", yaml_text(v)),
        "$hex" => format!("hex {}", yaml_text(v)),
        "$near" => match v {
            Y::Sequence(a) if a.len() == 2 => format!("near {} ± {}", sub(&a[0]), yaml_text(&a[1])),
            _ => return None,
        },
        // A variant with fields reads as Rust writes it: `Misconfigured { what: x, .. }`.
        k if variant_key(k) => match (v, in_words(v)) {
            (Y::Mapping(_), None) => format!("{k} {}", yaml_text(v)),
            _ => format!("{k}({})", sub(v)),
        },
        _ => return None,
    })
}

/// A reported variant as Rust writes it: `Full`'s payload in parentheses, a struct variant's
/// fields in braces (`HugePagesUnavailable { size: 1073741824, .. }`).
pub(super) fn variant_v(k: &str, v: &Canon) -> String {
    match v {
        Canon::Map(m) if m.len() == 1 && variant_key(&m[0].0.to_string()) => format!("{k}({})", variant_v(&m[0].0.to_string(), &m[0].1)),
        Canon::Map(_) => format!("{k} {}", show_v(v)),
        _ => format!("{k}({})", show_v(v)),
    }
}
