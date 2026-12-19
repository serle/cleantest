//! `compare`: an expectation against an actual, operator by operator.

use core::{cmp::Ordering, fmt::Write as _};
use std::str;

use cleantest_contract::matcher_name;
use regex::Regex;
use serde_yaml_ng::Value as Y;

use crate::{
    error::Error,
    value::{
        Canon, Ctx, OPERATORS, act,
        engine::{a_str_operand, bad_operand, kind_line, label, len_of, show_w, shown, some_of_null, text_order_refused, type_of, variant_key, variant_v},
        from_yaml,
        grammar::{Opd, RENAMED, opd_holds, operand, renamed, resolve},
        holds,
        layout::{act_vs, act_with, lines_diff},
        satisfies_arg, show_v, sym, tree, unknown_matcher, v_eq, v_ord, yaml_text,
    },
};
/// Compares `actual` with the expectation `want`, writing each difference as `path: …`.
pub(crate) fn compare(path: &str, want: &Y, actual: &Canon, ctx: &Ctx<'_>, out: &mut Vec<String>) {
    let diff = |out: &mut Vec<String>, msg: String| out.push(format!("{}: {msg}", label(path)));
    if let Canon::Unwritten(t) = actual {
        diff(out, format!("`{t}`'s Report wrote no value (a hand Report must write exactly one)"));
        return;
    }
    match (want, actual) {
        (Y::Mapping(m), a) if m.keys().any(|k| k.as_str().is_some_and(|k| k.starts_with('$') && !k.starts_with("$$"))) => {
            if let Some(k) = m.keys().find(|k| !k.as_str().is_some_and(|k| k.starts_with('$'))) {
                diff(out, format!("`{}` beside an operator: a mapping is operators or keys, never both", yaml_text(k)));
                return;
            }
            for (k, w) in m {
                let op = k.as_str().unwrap_or_default();
                // Two lists of one length that differ: one line per differing item, keyed by
                // its index, as `.is` reports them (a long expected list is never one line).
                if op == "$eq"
                    && let (Ok(o), Canon::List(al)) = (operand(w, ctx), a)
                    && let Canon::List(wl) = o.value()
                    && wl.len() == al.len()
                    && !v_eq(&Canon::List(wl.clone()), a)
                {
                    for (i, (x, y)) in wl.iter().zip(al).enumerate() {
                        if !v_eq(x, y) {
                            let got = if matches!(y, Canon::List(_) | Canon::Map(_)) { act(y) } else { show_v(y) };
                            out.push(format!("{path}[{i}]: expected == {}, got {got}", show_v(x)));
                        }
                    }
                    continue;
                }
                if let Err(e) = one_op(op, w, a, ctx) {
                    diff(out, e.to_string());
                    continue;
                }
                match (op, a) {
                    // Each item is its own line: `fills[2].price: expected …`.
                    ("$each", Canon::List(l)) => {
                        for (i, e) in l.iter().enumerate() {
                            compare(&format!("{path}[{i}]"), w, e, ctx, out);
                        }
                    }
                    ("$each", Canon::Map(mm)) => {
                        for (k, e) in mm {
                            compare(&join(path, &k.to_string()), w, e, ctx, out);
                        }
                    }
                    ("$each", other) => out.push(format!("{}: expected a list or map whose every item matches, got {}", label(path), act(other))),
                    // `Some` of a value that reports null keeps its marker: `{ Some: null }`.
                    ("$some", Canon::Map(m)) if some_of_null(m) => compare(path, w, &Canon::Null, ctx, out),
                    ("$some", inner) if !matches!(inner, Canon::Null) => compare(path, w, inner, ctx, out),
                    _ => {}
                }
            }
        }
        // A variant checked against another variant (`Ok(7)` against `Err(Full)`) is one
        // difference, not a missing key and an extra one.
        (Y::Mapping(m), Canon::Map(am))
            if m.len() == 1
                && am.len() == 1
                && m.keys().next().and_then(Y::as_str).is_some_and(variant_key)
                && variant_key(&am[0].0.to_string())
                && m.keys().next().and_then(Y::as_str) != Some(am[0].0.to_string().as_str()) =>
        {
            let (ak, av) = &am[0];
            diff(out, format!("expected {}, got {}", shown(want, ctx), variant_v(&ak.to_string(), av)));
        }
        // `{ V: { .. } }` is "variant `V`, any fields": a unit variant (reported as its bare
        // name) has none, and none is any.
        (Y::Mapping(m), Canon::Str(s))
            if m.len() == 1
                && m.keys().next().and_then(Y::as_str) == Some(s.as_str())
                && variant_key(s)
                && matches!(m.values().next(), Some(Y::Mapping(f)) if f.len() == 1 && f.contains_key("..")) => {}
        (Y::Mapping(m), Canon::Map(am)) => {
            let partial = m.keys().any(|k| k.as_str() == Some(".."));
            for (k, w) in m {
                if k.as_str() == Some("..") {
                    continue;
                }
                let key = scalar_key(k);
                let sub = join(path, &key);
                let absent = matches!(w, Y::Mapping(wm) if wm.len() == 1 && wm.contains_key("$absent"));
                match (am.iter().find(|(ak, _)| ak.to_string() == key), absent) {
                    (None, true) => {}
                    (Some((_, av)), true) => out.push(format!("{sub}: expected absent, got {}", act(av))),
                    (Some((_, av)), false) => compare(&sub, w, av, ctx, out),
                    (None, false) => out.push(format!("{sub}: expected {}, got nothing (the report has no such key)", shown(w, ctx))),
                }
            }
            if !partial {
                for (ak, av) in am {
                    let key = ak.to_string();
                    if !m.keys().any(|k| scalar_key(k) == key) {
                        out.push(format!("{}: expected nothing, got {} (add it, or end the map with `..`)", join(path, &key), act(av)));
                    }
                }
            }
        }
        (Y::Sequence(s), Canon::List(l)) => {
            let partial = s.last().and_then(Y::as_str) == Some("..");
            let s = if partial { &s[..s.len() - 1] } else { &s[..] };
            if (!partial && s.len() != l.len()) || (partial && l.len() < s.len()) {
                let short = format!(" ({actual})");
                diff(
                    out,
                    format!(
                        "expected {}{} items, got {}{}",
                        if partial { "at least " } else { "" },
                        s.len(),
                        l.len(),
                        act_with(actual, &short, " items")
                    ),
                );
                return;
            }
            for (i, (w, a)) in s.iter().zip(l).enumerate() {
                compare(&format!("{path}[{i}]"), w, a, ctx, out);
            }
        }
        (w, a) if v_eq(&from_yaml(w), a) => {}
        (w, a) => match bad_operand(&from_yaml(w), a) {
            Some(e) => diff(out, e),
            None if let Some(l) = lines_diff("", &from_yaml(w), a) => diff(out, l),
            None => diff(
                out,
                kind_line("", &from_yaml(w), a).unwrap_or_else(|| format!("expected {}, got {}", shown(w, ctx), act_vs(&from_yaml(w), a))),
            ),
        },
    }
}

/// One operator of a mapping. `Err` is the difference line's message.
#[expect(clippy::too_many_lines, reason = "one arm per operator")]
pub(super) fn one_op(op: &str, w: &Y, a: &Canon, ctx: &Ctx<'_>) -> Result<(), Error> {
    if let Some((_, new)) = RENAMED.iter().find(|(old, _)| *old == op) {
        return Err(Error::Mismatch(renamed(op, new)));
    }
    let o = if op == "$ref" {
        let p = w.as_str().ok_or_else(|| Error::Mismatch("`$ref` takes a path".into()))?;
        Opd::Val(resolve(p, ctx)?, p.to_owned())
    } else {
        operand(w, ctx)?
    };
    let fail = |what: String| Err(Error::Mismatch(format!("expected {what}, got {}", act(a))));
    let truth = |w: &Y| w.as_bool().unwrap_or(true);
    if matches!(op, "$ref" | "$eq" | "$ne" | "$lt" | "$le" | "$gt" | "$ge")
        && let Some(e) = bad_operand(&o.value(), a)
    {
        return Err(Error::Mismatch(e));
    }
    match op {
        "$anything" | "$absent" if !matches!(w, Y::Null | Y::Bool(true)) => Err(Error::Mismatch(format!("`{op}` takes no value (or `true`), not `{}`", yaml_text(w)))),
        "$anything" => Ok(()),
        "$absent" => fail("absent".into()),
        "$ref" | "$eq" => {
            if opd_holds(&o, a, ctx) {
                Ok(())
            } else if let Some(line) = lines_diff(if op == "$ref" { "" } else { "== " }, &o.value(), a) {
                Err(Error::Mismatch(line))
            } else if let Some(line) = kind_line(if op == "$ref" { "" } else { "== " }, &o.value(), a) {
                Err(Error::Mismatch(line))
            } else if op == "$ref" {
                Err(Error::Mismatch(format!("expected {}, got {}", o.show(), act_vs(&o.value(), a))))
            } else {
                Err(Error::Mismatch(format!("expected == {}, got {}", o.show(), act_vs(&o.value(), a))))
            }
        }
        "$ne" => {
            if opd_holds(&o, a, ctx) {
                fail(format!("!= {}", o.show()))
            } else {
                Ok(())
            }
        }
        "$lt" | "$gt" | "$le" | "$ge" => {
            let w = o.value();
            if matches!(a, Canon::Text(..)) || matches!(w, Canon::Text(..)) {
                return Err(Error::Mismatch(text_order_refused(op, a, &w)));
            }
            match v_ord(a, &w) {
                Some(ord) => {
                    let ok = match op {
                        "$lt" => ord.is_lt(),
                        "$gt" => ord.is_gt(),
                        "$le" => ord.is_le(),
                        _ => ord.is_ge(),
                    };
                    if ok { Ok(()) } else { fail(format!("{} {}", sym(op), o.show())) }
                }
                None => {
                    let an = |t: &str| if t == "int" { format!("an {t}") } else { format!("a {t}") };
                    Err(Error::Mismatch(format!(
                        "expected {} {}, got {} ({} and {} do not compare)",
                        sym(op),
                        o.show(),
                        act(a),
                        an(type_of(a)),
                        an(type_of(&w))
                    )))
                }
            }
        }
        "$near" => {
            // `$near: [v, max_abs_error]` (googletest's `near`).
            let Y::Sequence(args) = w else {
                return Err(Error::Mismatch("$near takes [value, max_abs_error]".into()));
            };
            let [v, tol] = args.as_slice() else {
                return Err(Error::Mismatch("$near takes [value, max_abs_error]".into()));
            };
            let tol = tol.as_f64().ok_or_else(|| Error::Mismatch("$near: max_abs_error is a number".into()))?;
            let o = operand(v, ctx)?;
            let as_f = |v: &Canon| match v {
                Canon::Float(f) => Some(*f),
                Canon::Int(i) => Some(*i as f64),
                Canon::Big(u) => Some(*u as f64),
                _ => None,
            };
            match (as_f(&o.value()), as_f(a)) {
                (Some(w), Some(g)) if (w - g).abs() <= tol => Ok(()),
                _ => fail(format!("near {} ± {tol}", o.show())),
            }
        }
        "$one_of" | "$none_of" => {
            let Y::Sequence(items) = w else { return Err(Error::Mismatch(format!("{op} takes a list"))) };
            let any = items.iter().any(|i| holds(i, a, ctx));
            if any == (op == "$one_of") {
                Ok(())
            } else {
                fail(format!("{} {}", if op == "$one_of" { "one of" } else { "none of" }, shown(w, ctx)))
            }
        }
        "$matches_regex" => {
            // The whole string matches (googletest's `matches_regex` is anchored).
            let re = w.as_str().ok_or_else(|| Error::Mismatch("$matches_regex takes a regex".into()))?;
            let anchored = Regex::new(&format!("^(?:{re})$"))
                .map_err(|e| format!("$matches_regex: `{re}` is not a regex: {e}"))
                .map_err(Error::Mismatch)?;
            match a.text() {
                Some(s) if anchored.is_match(s) => Ok(()),
                _ => fail(format!("a string matching /{re}/")),
            }
        }
        "$contains_substring" => {
            let sub = w.as_str().ok_or_else(|| Error::Mismatch("$contains_substring takes a string".into()))?;
            match a.text() {
                Some(s) if s.contains(sub) => Ok(()),
                _ => fail(format!("a string containing {sub:?}")),
            }
        }
        "$contains" => {
            // Some item of a list (or value of a map) matches `w` (a value is equality).
            let items: Vec<&Canon> = match a {
                Canon::List(l) => l.iter().collect(),
                Canon::Map(m) => m.iter().map(|(_, v)| v).collect(),
                Canon::Str(_) | Canon::Text(..) => {
                    let sub = match a_str_operand(w, ctx) {
                        Some(t) => format!("{t:?}"),
                        None => show_w(w, ctx),
                    };
                    return Err(Error::Mismatch(format!(
                        "expected a list or map containing {}, got {}; a substring is `.contains_substring({sub})`",
                        show_w(w, ctx),
                        act(a)
                    )));
                }
                _ => return fail(format!("a list or map containing {}", show_w(w, ctx))),
            };
            if items.iter().any(|e| holds(w, e, ctx)) {
                Ok(())
            } else {
                fail(format!("containing {}", show_w(w, ctx)))
            }
        }
        "$superset_of" | "$subset_of" => {
            let Y::Sequence(items) = w else { return Err(Error::Mismatch(format!("{op} takes a list"))) };
            let Canon::List(l) = a else { return fail(format!("a list, {} {}", words_of(op), shown(w, ctx))) };
            let odd: Vec<String> = if op == "$superset_of" {
                items.iter().filter(|i| !l.iter().any(|e| holds(i, e, ctx))).map(|i| show_w(i, ctx)).collect()
            } else {
                l.iter().filter(|e| !items.iter().any(|i| holds(i, e, ctx))).map(show_v).collect()
            };
            let what = if op == "$superset_of" { "missing" } else { "not in it" };
            if odd.is_empty() {
                Ok(())
            } else {
                Err(Error::Mismatch(format!("expected {} {}, got {} ({what}: {})", words_of(op), shown(w, ctx), act(a), odd.join(", "))))
            }
        }
        "$starts_with" | "$ends_with" => {
            let p = w.as_str().ok_or_else(|| Error::Mismatch(format!("{op} takes a string")))?;
            match a.text() {
                Some(s) if (op == "$starts_with" && s.starts_with(p)) || (op == "$ends_with" && s.ends_with(p)) => Ok(()),
                _ => fail(format!("a string {} {p:?}", if op == "$starts_with" { "starting with" } else { "ending with" })),
            }
        }
        "$each" => Ok(()), // compared item by item in `compare`, one line per item
        "$unordered_elements_are" => {
            let Y::Sequence(items) = w else {
                return Err(Error::Mismatch("$unordered_elements_are takes a list".into()));
            };
            let Canon::List(l) = a else { return fail(format!("the items {} in any order", shown(w, ctx))) };
            let mut used = vec![false; l.len()];
            let all_found = l.len() == items.len()
                && items.iter().all(|i| {
                    let hit = l.iter().enumerate().position(|(j, e)| !used[j] && holds(i, e, ctx));
                    hit.map(|j| used[j] = true).is_some()
                });
            if all_found { Ok(()) } else { fail(format!("the items {} in any order", shown(w, ctx))) }
        }
        "$len" => match len_of(a) {
            Some(n) if holds(w, &Canon::Int(n as i128), ctx) => Ok(()),
            Some(n) => Err(Error::Mismatch(format!("expected length {}, got {n}{}", show_w(w, ctx), act_with(a, &format!(" ({a})"), " items")))),
            None => fail(format!("length {}", show_w(w, ctx))),
        },
        "$char_count" => match a {
            Canon::Str(s) | Canon::Text(s, _) => {
                let n = s.chars().count();
                if holds(w, &Canon::Int(n as i128), ctx) {
                    Ok(())
                } else {
                    Err(Error::Mismatch(format!("expected char count {}, got {n} ({a})", show_w(w, ctx))))
                }
            }
            _ => fail(format!("char count {}", show_w(w, ctx))),
        },
        "$is_empty" => match len_of(a) {
            Some(n) if (n == 0) == truth(w) => Ok(()),
            _ => fail(if truth(w) { "empty".into() } else { "not empty".into() }),
        },
        "$is_sorted" | "$all_unique" => {
            let Canon::List(l) = a else { return fail(format!("a list, {}", words_of(op))) };
            if op == "$is_sorted" && l.iter().any(|v| matches!(v, Canon::Text(..))) {
                let t = l.iter().find(|v| matches!(v, Canon::Text(..))).cloned().unwrap_or(Canon::Null);
                return Err(Error::Mismatch(text_order_refused("$is_sorted", &t, &Canon::Null)));
            }
            // A map (a struct's report) has no order, so either verdict on a list of them would
            // hold whatever the order: the check is refused, with the field's list to check.
            if op == "$is_sorted" && l.iter().any(|v| matches!(v, Canon::Map(..))) {
                return Err(Error::Mismatch("$is_sorted cannot order a list of maps: a map (a struct's or a map's report) has no order in a report, so neither verdict would say anything; check one field's list (`.at(..)` in Rust, or the field's own list in YAML), or check the order in Rust with the type's own `Ord`".to_owned()));
            }
            let ok = if op == "$is_sorted" {
                l.windows(2).all(|p| v_ord(&p[0], &p[1]).is_some_and(Ordering::is_le))
            } else {
                l.iter().enumerate().all(|(i, x)| !l[..i].iter().any(|y| v_eq(y, x)))
            };
            if ok == truth(w) {
                Ok(())
            } else {
                fail(if truth(w) { words_of(op).to_owned() } else { format!("not {}", words_of(op)) })
            }
        }
        "$hex" => {
            let h: String = w
                .as_str()
                .ok_or_else(|| Error::Mismatch("$hex takes a string".into()))?
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect();
            match a {
                Canon::Bytes(b) if hex(b) == h.to_lowercase() => Ok(()),
                _ => fail(format!("hex {h}")),
            }
        }
        "$type" => {
            let t = w.as_str().ok_or_else(|| Error::Mismatch("$type takes a type name".into()))?;
            let got = type_of(a);
            if got == t || (t == "number" && matches!(got, "int" | "float")) {
                Ok(())
            } else {
                fail(format!("type {t}"))
            }
        }
        "$variant" => {
            let n = w.as_str().ok_or_else(|| Error::Mismatch("$variant takes a variant name".into()))?;
            match a {
                Canon::Str(s) | Canon::Text(s, _) if s == n => Ok(()),
                Canon::Map(m) if m.len() == 1 && m[0].0.to_string() == n => Ok(()),
                _ => fail(format!("variant {n}")),
            }
        }
        "$some" => match a {
            Canon::Null => fail(format!("Some({})", show_w(w, ctx))),
            _ => Ok(()), // the inside is compared in `compare`, under the same path
        },
        "$is_nan" => match a {
            Canon::Float(f) if f.is_nan() == truth(w) => Ok(()),
            Canon::Int(_) | Canon::Big(_) if !truth(w) => Ok(()),
            _ => fail(if truth(w) { "NaN".into() } else { "not NaN".into() }),
        },
        "$is_finite" => match a {
            Canon::Float(f) if f.is_finite() == truth(w) => Ok(()),
            Canon::Int(_) | Canon::Big(_) if truth(w) => Ok(()),
            _ => fail(if truth(w) { "a finite number".into() } else { "not a finite number".into() }),
        },
        "$not" => {
            if holds(w, a, ctx) {
                fail(format!("not {}", shown(w, ctx)))
            } else {
                Ok(())
            }
        }
        "$any_of" | "$all_of" => {
            let Y::Sequence(items) = w else { return Err(Error::Mismatch(format!("{op} takes a list"))) };
            if op == "$any_of" {
                return if items.iter().any(|i| holds(i, a, ctx)) {
                    Ok(())
                } else {
                    fail(format!("any of {}", shown(w, ctx)))
                };
            }
            // `$all_of` names the parts that failed, not the whole list.
            let failed: Vec<String> = items.iter().filter(|i| !holds(i, a, ctx)).map(|i| shown(i, ctx)).collect();
            if failed.is_empty() { Ok(()) } else { fail(format!("{} (in all of)", failed.join(" and "))) }
        }
        "$satisfies" => {
            let (name, arg) = satisfies_arg(w)?;
            let Some(m) = ctx.matchers.iter().find(|m| matcher_name(**m) == name) else {
                return Err(Error::Mismatch(unknown_matcher(&name, ctx.matchers)));
            };
            let arg_v = match operand(&arg, ctx)? {
                Opd::Val(v, _) => v,
                Opd::Lit(y) => from_yaml(&y),
            };
            let mut why = String::new();
            if m.check_with(&tree(a), &tree(&arg_v), &mut why) {
                Ok(())
            } else {
                let shown = if arg.is_null() { name } else { format!("{name}({})", show_w(&arg, ctx)) };
                Err(Error::Mismatch(format!(
                    "expected to satisfy {shown}, got {}{}",
                    act(a),
                    if why.is_empty() { String::new() } else { format!(" ({why})") }
                )))
            }
        }
        _ => Err(Error::Mismatch(format!("unknown operator `{op}`; expected one of {}", OPERATORS.join(", ")))),
    }
}

/// An operator's name in the words a report uses (one spelling for a Rust check and its YAML
/// twin).
pub(super) fn words_of(op: &str) -> &'static str {
    match op {
        "$superset_of" => "a superset of",
        "$subset_of" => "a subset of",
        "$is_sorted" => "sorted",
        "$all_unique" => "all unique",
        _ => "matching",
    }
}

/// `path.key` in the one path grammar: a key that is not bare (letters, digits, `_` and `-`; an
/// operator keeps its `$`) is quoted, so `m."window.ms"` names one key, never two.
pub(super) fn join(path: &str, key: &str) -> String {
    let name = key.strip_prefix('$').unwrap_or(key);
    let bare = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '-');
    let key = if bare {
        key.to_owned()
    } else {
        format!("\"{}\"", key.replace('\\', "\\\\").replace('"', "\\\""))
    };
    if path.is_empty() { key } else { format!("{path}.{key}") }
}

pub(super) fn scalar_key(k: &Y) -> String {
    match k {
        Y::String(s) => s.strip_prefix('$').filter(|s| s.starts_with('$')).map_or_else(|| s.clone(), str::to_owned),
        other => yaml_text(other),
    }
}

/// Bytes as text, when every byte is printable ASCII or `\r`, `\n`, `\t`.
pub(super) fn printable(b: &[u8]) -> Option<&str> {
    b.iter().all(|x| matches!(x, 0x20..=0x7e | b'\r' | b'\n' | b'\t')).then(|| str::from_utf8(b).ok()).flatten()
}

/// Bytes as `{ $hex: "…" }` writes them: two digits a byte, a space between (`50 4f 4e 47`).
pub(super) fn spaced_hex(b: &[u8]) -> String {
    let mut s = String::new();
    for (i, x) in b.iter().enumerate() {
        if i > 0 {
            s.push(' ');
        }
        let _ = write!(s, "{x:02x}");
    }
    s
}

pub(super) fn hex(b: &[u8]) -> String {
    let mut s = String::new();
    for x in b {
        let _ = write!(s, "{x:02x}");
    }
    s
}
