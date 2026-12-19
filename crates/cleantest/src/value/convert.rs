//! `Canon` as a `Report`, YAML into `Canon`, matchers by name, and `Canon` as a `Tree`.

use cleantest_contract::{Matcher, Report, Sink, Tree, matcher_name};
use serde_yaml_ng::Value as Y;

use crate::{error::Error, value::Canon};
/// A reported value written back as a report: how a part of a value (`.at(path)`, a `$ref`)
/// is checked by the same matchers as a whole one.
impl Report for Canon {
    fn report(&self, out: Sink<'_>) {
        match self {
            Self::Null | Self::Unwritten(_) => out.null(),
            Self::Bool(b) => out.bool(*b),
            Self::Int(i) => out.int(*i),
            Self::Big(u) => out.uint(*u),
            Self::Float(f) => out.float(*f),
            Self::Str(s) => out.str(s),
            Self::Text(s, _) => out.text(format_args!("{s}")),
            Self::Bytes(b) => out.bytes(b),
            Self::Dur(d) => out.duration(*d),
            Self::Slot(c, n) => out.slot(c, *n),
            Self::List(l) => out.list(|li| {
                for x in l {
                    li.item(x);
                }
            }),
            Self::Map(m) => out.map(|mm| {
                for (k, v) in m {
                    mm.pair(k, v);
                }
            }),
        }
    }
}

/// A YAML value as a typed one: how every YAML literal becomes an operand, and how a `types:`
/// entry is read by `s.get`. Integers stay exact (a number beyond `u64` is a float in YAML;
/// quote it, and the quoted-integer rule reads it exactly).
pub(crate) fn from_yaml(y: &Y) -> Canon {
    match y {
        Y::Null => Canon::Null,
        Y::Bool(b) => Canon::Bool(*b),
        Y::Number(n) => n
            .as_i64()
            .map(|i| Canon::Int(i.into()))
            .or_else(|| n.as_u64().map(|u| Canon::Int(u.into())))
            .unwrap_or_else(|| Canon::Float(n.as_f64().unwrap_or(f64::NAN))),
        Y::String(s) => Canon::Str(s.clone()),
        Y::Sequence(s) => Canon::List(s.iter().map(from_yaml).collect()),
        Y::Mapping(m) => Canon::Map(m.iter().map(|(k, v)| (from_yaml(k), from_yaml(v))).collect()),
        Y::Tagged(t) => from_yaml(&t.value),
    }
}

/// `$satisfies: name` or `$satisfies: { name: arg }`.
pub(crate) fn satisfies_arg(w: &Y) -> Result<(String, Y), Error> {
    match w {
        Y::String(n) => Ok((n.clone(), Y::Null)),
        Y::Mapping(m) if m.len() == 1 => {
            let (k, v) = m.iter().next().expect("invariant: the match guard checked the map has one entry");
            Ok((k.as_str().ok_or_else(|| Error::Operator("$satisfies: a matcher's name is a word".into()))?.to_owned(), v.clone()))
        }
        _ => Err(Error::Operator("$satisfies takes a matcher's name, or `{ name: argument }`".into())),
    }
}

/// The words every unknown-matcher message holds: a chain reports it as a naming error.
pub(crate) const UNKNOWN_MATCHER: &str = "$satisfies: no matcher named";

/// The message for a `$satisfies` name nothing registered. With nothing registered at all (a
/// free chain), it says where custom matchers come from.
pub(crate) fn unknown_matcher(name: &str, have: &[&'static dyn Matcher]) -> String {
    if have.is_empty() {
        return format!(
            "$satisfies: no matcher named `{name}`, and no matchers are registered here: outside a scenario, pass the matcher itself (`.satisfies(M)`, `.satisfies_with(M, arg)`, where `M` is your matcher's value); in a test that performs its steps in code, register a type's with `.matchers_of::<T>()`"
        );
    }
    let names: Vec<_> = have.iter().map(|m| matcher_name(*m)).collect();
    format!("$satisfies: no matcher named `{name}`; this type registers: [{}] (`#[sut(matchers = [..])]`)", names.join(", "))
}

/// Every `$satisfies` name in a YAML document.
pub(crate) fn satisfies_names(y: &Y, out: &mut Vec<String>) {
    match y {
        Y::Mapping(m) => {
            for (k, v) in m {
                if k.as_str() == Some("$satisfies") {
                    if let Ok((n, _)) = satisfies_arg(v) {
                        out.push(n);
                    }
                } else {
                    satisfies_names(v, out);
                }
            }
        }
        Y::Sequence(s) => s.iter().for_each(|v| satisfies_names(v, out)),
        _ => {}
    }
}

/// A reported value as the public tree a custom matcher reads. An integer beyond `i128` is
/// its decimal text (exact, never clamped).
pub(crate) fn tree(v: &Canon) -> Tree {
    match v {
        Canon::Null | Canon::Unwritten(_) => Tree::Null,
        Canon::Bool(b) => Tree::Bool(*b),
        Canon::Int(i) => Tree::Int(*i),
        Canon::Big(u) => Tree::Str(u.to_string()),
        Canon::Float(f) => Tree::Float(*f),
        Canon::Str(s) | Canon::Text(s, _) => Tree::Str(s.clone()),
        Canon::Bytes(b) => Tree::Bytes(b.clone()),
        Canon::Dur(d) => Tree::Duration(*d),
        Canon::Slot(c, n) => Tree::Str(format!("{c}#{n}")),
        Canon::List(l) => Tree::List(l.iter().map(tree).collect()),
        Canon::Map(m) => Tree::Map(m.iter().map(|(k, v)| (tree(k), tree(v))).collect()),
    }
}
