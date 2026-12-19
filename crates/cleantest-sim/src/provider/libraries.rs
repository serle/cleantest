//! `world.libraries:`: each library file absent, simulated (its keys, the symbols it lacks,
//! whether it is preloaded), present and failing to load, or routed to the real dynamic linker;
//! and the world's checked set of them.
//!
//! ```yaml
//! world:
//!   libraries:
//!     libctquote.so.1: { version: 3, missing: [cq_reset] }      # `version` is a key of the family's
//!     libctfeed.so.1: absent
//!     libctbroken.so.1: { fails: "libctbroken.so.1: undefined symbol: cq_missing" }
//!     libctcard.so.1: { backend: software }
//! ```
//!
//! cleantest reads `backend`, `missing`, `preloaded` and `fails`. Every other key goes to the type
//! the file's block names under `keys:`, and a key nobody reads is a load error. A simulated file
//! brings in each file its block lists under `needs:`, as a loader loads what an object needs.

use std::{
    borrow::ToOwned,
    collections::BTreeMap,
    format,
    string::{String, ToString as _},
    vec::Vec,
};

use serde::{Deserialize, Serialize};

use super::linked;

/// Where a library's calls go.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Backend {
    /// The fakes of the linked crate that simulates the file.
    #[default]
    Fake,
    /// The real dynamic linker and the real library.
    Real,
    /// The real library over a software device, which a linked crate states with its probe.
    Software,
}

/// One soname's declaration as written: `absent`, or a map.
#[derive(Clone, Debug, PartialEq, Deserialize, Serialize)]
#[serde(untagged)]
pub(crate) enum LibraryDecl {
    /// `absent`.
    Word(Word),
    /// `{ backend, missing, preloaded, fails }`, and the keys of the family's.
    Present(Present),
}

/// The one-word declaration.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Word {
    /// No library of that name.
    Absent,
}

/// A present library's keys.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
pub(crate) struct Present {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub(super) missing: Vec<String>,
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub(super) preloaded: bool,
    /// The loader's text: present, and failing to load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) fails: Option<String>,
    #[serde(default)]
    pub(super) backend: Backend,
    /// Every other key: the family's, read into the type its block names under `keys:`.
    #[serde(flatten)]
    pub(super) rest: BTreeMap<String, serde_json::Value>,
}

/// `world.libraries:`: each soname's declaration, in soname order.
#[derive(Clone, Debug, Default, PartialEq, Deserialize, Serialize)]
#[serde(transparent)]
pub(crate) struct LibrariesDecl(pub(crate) BTreeMap<String, LibraryDecl>);

impl LibrariesDecl {
    /// The first software device a `backend: software` library needs that this host lacks, with
    /// the probe's reason.
    pub(crate) fn missing_software(&self) -> Option<(&'static str, String)> {
        self.0.iter().find_map(|(soname, d)| match d {
            LibraryDecl::Present(Present { backend: Backend::Software, .. }) => {
                let row = linked::software_device(soname)?;
                let present = linked::probe(row.name).unwrap_or(false);
                (!present).then(|| (row.name, format!("`{soname}` under `backend: software` needs `{}`, which this host lacks", row.name)))
            }
            _ => None,
        })
    }
    /// The declaration as a child's descriptor carries it: one line per library, its fields
    /// separated by tabs (`<soname> absent`, or `<soname> present <keys> <missing>
    /// <preloaded> <backend> <fails>`). An absent value is `-`; a present one is tagged (`j:`,
    /// `l:`, `t:`; the family's keys are JSON), and every text is escaped ([`escape`]), so a declared text holding a
    /// tab, a newline or a separator, or reading `-`, comes back as written.
    pub(crate) fn to_lines(&self) -> Vec<String> {
        self.0
            .iter()
            .map(|(soname, d)| match d {
                LibraryDecl::Word(_) => format!("{}\tabsent", escape(soname)),
                LibraryDecl::Present(p) => {
                    let version = if p.rest.is_empty() {
                        "-".to_owned()
                    } else {
                        format!("j:{}", escape(&serde_json::Value::from_iter(p.rest.clone()).to_string()))
                    };
                    let missing = if p.missing.is_empty() {
                        "-".to_owned()
                    } else {
                        format!("l:{}", p.missing.iter().map(|m| escape(m)).collect::<Vec<_>>().join(","))
                    };
                    let backend = match p.backend {
                        Backend::Fake => "fake",
                        Backend::Real => "real",
                        Backend::Software => "software",
                    };
                    let fails = p.fails.as_deref().map_or_else(|| "-".to_owned(), |f| format!("t:{}", escape(f)));
                    format!("{}\tpresent\t{version}\t{missing}\t{}\t{backend}\t{fails}", escape(soname), p.preloaded)
                }
            })
            .collect()
    }
    /// The declaration from a child descriptor's lines ([`to_lines`](Self::to_lines)); `None`
    /// when a line is not one `to_lines` writes.
    pub(crate) fn from_lines<'a>(lines: impl IntoIterator<Item = &'a str>) -> Option<Self> {
        let mut out = BTreeMap::new();
        for l in lines {
            let f: Vec<&str> = l.split('\t').collect();
            let d = match f.as_slice() {
                [_, "absent"] => LibraryDecl::Word(Word::Absent),
                [_, "present", version, missing, preloaded, backend, fails] => LibraryDecl::Present(Present {
                    rest: match *version {
                        "-" => BTreeMap::new(),
                        v => match serde_json::from_str(&unescape(v.strip_prefix("j:")?)?).ok()? {
                            serde_json::Value::Object(m) if !m.is_empty() => m.into_iter().collect(),
                            _ => return None,
                        },
                    },
                    missing: match *missing {
                        "-" => Vec::new(),
                        m => m.strip_prefix("l:")?.split(',').map(unescape).collect::<Option<_>>()?,
                    },
                    preloaded: preloaded.parse().ok()?,
                    backend: match *backend {
                        "fake" => Backend::Fake,
                        "real" => Backend::Real,
                        "software" => Backend::Software,
                        _ => return None,
                    },
                    fails: match *fails {
                        "-" => None,
                        t => Some(unescape(t.strip_prefix("t:")?)?),
                    },
                }),
                _ => return None,
            };
            out.insert(unescape(f[0])?, d);
        }
        Some(Self(out))
    }
}

/// `s` with `%`, the separators (tab, `,`, `;`, `=`) and line ends written as `%XX`, so a
/// descriptor line holds it whole.
fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '%' | '\t' | '\n' | '\r' | ',' | ';' | '=' => out.push_str(&format!("%{:02X}", u32::from(c))),
            c => out.push(c),
        }
    }
    out
}

/// What [`escape`] wrote; `None` for a `%` not followed by two hex digits.
fn unescape(s: &str) -> Option<String> {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(at) = rest.find('%') {
        out.push_str(&rest[..at]);
        let hex = rest.get(at + 1..at + 3)?;
        out.push(char::from(u8::from_str_radix(hex, 16).ok()?));
        rest = &rest[at + 3..];
    }
    out.push_str(rest);
    Some(out)
}

#[cfg(test)]
mod tests {
    use std::{borrow::ToOwned, collections::BTreeMap, vec, vec::Vec};

    use super::{Backend, LibrariesDecl, LibraryDecl, Present, Word};

    #[test]
    fn a_declaration_crosses_the_descriptor_whole() {
        let decl = LibrariesDecl(BTreeMap::from([
            ("libctfeed.so.1".to_owned(), LibraryDecl::Word(Word::Absent)),
            (
                "libctquote.so.1".to_owned(),
                LibraryDecl::Present(Present {
                    rest: BTreeMap::from([
                        ("version".to_owned(), serde_json::json!({ "node": "CQ_1.2", "odd": "a=b;c,d%\t" })),
                        ("depth".to_owned(), serde_json::json!(3)),
                    ]),
                    missing: vec!["cq_mid".to_owned(), "cq,reset".to_owned()],
                    preloaded: true,
                    fails: None,
                    backend: Backend::Fake,
                }),
            ),
            (
                "libctbroken.so.1".to_owned(),
                LibraryDecl::Present(Present {
                    rest: BTreeMap::from([("version".to_owned(), serde_json::json!("-"))]),
                    missing: Vec::new(),
                    preloaded: false,
                    fails: Some("line one\n\tline two: -".to_owned()),
                    backend: Backend::Fake,
                }),
            ),
            (
                "libctcard.so.1".to_owned(),
                LibraryDecl::Present(Present {
                    backend: Backend::Software,
                    ..Present::default()
                }),
            ),
        ]));
        let lines = decl.to_lines();
        assert!(lines.iter().all(|l| !l.contains('\n')), "one line each: {lines:?}");
        assert_eq!(LibrariesDecl::from_lines(lines.iter().map(std::string::String::as_str)), Some(decl));
    }

    #[test]
    fn a_line_it_did_not_write_is_refused() {
        for l in [
            "libctquote.so.1\tpresent\t-\t-\tmaybe\tfake\t-",
            "libctquote.so.1\tpresent\t-\t-\tfalse\tfaked\t-",
            "libctquote.so.1\tpresent\tv3\t-\tfalse\tfake\t-",
            "libctquote.so.1\tpresent\t-\t-\tfalse\tfake\tbroken",
            "libctquote.so.1\tpresent\tj:%4\t-\tfalse\tfake\t-",
            "libctquote.so.1\tpresent\tj:[1]\t-\tfalse\tfake\t-",
        ] {
            assert_eq!(LibrariesDecl::from_lines([l]), None, "{l}");
        }
    }
}
