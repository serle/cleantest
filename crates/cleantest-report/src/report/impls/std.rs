//! `Report` for the `std` types: hashed collections, paths and the OS string types.

use core::fmt::{self, Write as _};
use std::{
    collections::{HashMap, HashSet},
    format,
    hash::BuildHasher,
    io,
    path::{Path, PathBuf},
    vec::Vec,
};

use crate::{Event, Report, Sink};

/// An I/O error, as a refusal of `in_world` (`io::Result<Self>`) or a verb reports it: its
/// kind as a word, and the OS error number when there is one (`{ kind: NotFound, errno: 2 }`).
impl Report for io::Error {
    fn report(&self, out: Sink<'_>) {
        let kind = format!("{:?}", self.kind());
        out.map(|m| {
            m.entry_with("kind", |o| o.word(&kind));
            if let Some(n) = self.raw_os_error() {
                m.entry("errno", &n);
            }
        });
    }
}

/// The bytes a value sorts by: a value's report, encoded so integers sort by value and
/// strings by their text. Deterministic whatever the hasher, so a hash container reports
/// the same way in every run.
fn sort_key(r: &(impl Report + ?Sized)) -> Vec<u8> {
    struct W<'a>(&'a mut Vec<u8>);
    impl fmt::Write for W<'_> {
        fn write_str(&mut self, s: &str) -> fmt::Result {
            self.0.extend_from_slice(s.as_bytes());
            Ok(())
        }
    }
    let mut k = Vec::new();
    r.report(Sink::new(&mut |e| match e {
        Event::Int(i) if i < 0 => {
            k.push(1);
            k.extend_from_slice(&(!i.unsigned_abs()).to_be_bytes());
        }
        Event::Int(i) => {
            k.push(2);
            k.extend_from_slice(&i.unsigned_abs().to_be_bytes());
        }
        Event::Uint(u) => {
            k.push(2);
            k.extend_from_slice(&u.to_be_bytes());
        }
        Event::Float(f) => {
            k.push(3);
            k.extend_from_slice(&f.to_bits().to_be_bytes());
        }
        Event::Str(s) | Event::Word(s) => {
            k.push(4);
            k.extend_from_slice(s.as_bytes());
            k.push(0);
        }
        Event::Text(a) | Event::Ordered { text: a, .. } => {
            k.push(4);
            let _ = W(&mut k).write_fmt(a);
            k.push(0);
        }
        Event::Bytes(b) | Event::Pod { bytes: b, .. } => {
            k.push(5);
            k.extend_from_slice(b);
        }
        other => {
            k.push(6);
            let _ = write!(W(&mut k), "{other:?}");
        }
    }));
    k
}

/// Entries are written sorted by key (numbers by value, strings by text), not in the
/// hasher's order, so the report is the same in every run.
impl<K: Report, V: Report, H: BuildHasher> Report for HashMap<K, V, H> {
    fn report(&self, out: Sink<'_>) {
        let mut es: Vec<_> = self.iter().map(|(k, v)| (sort_key(k), k, v)).collect();
        es.sort_by(|a, b| a.0.cmp(&b.0));
        out.map(|m| {
            for (_, k, v) in es {
                m.pair(k, v);
            }
        });
    }
}
/// Items are written sorted (numbers by value, strings by text), so a set compares with a
/// sorted list, the same way in every run.
impl<T: Report, H: BuildHasher> Report for HashSet<T, H> {
    fn report(&self, out: Sink<'_>) {
        let mut es: Vec<_> = self.iter().map(|v| (sort_key(v), v)).collect();
        es.sort_by(|a, b| a.0.cmp(&b.0));
        out.list(|l| {
            for (_, v) in es {
                l.item(v);
            }
        });
    }
}
impl Report for Path {
    fn report(&self, out: Sink<'_>) {
        out.text(format_args!("{}", self.display()));
    }
}
impl Report for PathBuf {
    fn report(&self, out: Sink<'_>) {
        self.as_path().report(out);
    }
}
