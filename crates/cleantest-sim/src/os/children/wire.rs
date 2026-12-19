//! A child's reported value across the process boundary: its [`Report`] events written as bytes
//! into its ring, and read back in the test process as a [`ChildValue`] that reports the same
//! events. A value compared by its own type (`Sink::ordered`) or read through a Pod layout
//! crosses as its text and its bytes: the test process has no value of the child's type.

use core::{fmt, str, time::Duration};
use std::{format, string::String, vec::Vec};

use cleantest_report::{__private::sink_events, Event, Report, Sink};

/// One tag byte per event kind, then its payload (lengths and numbers little-endian).
mod tag {
    pub(super) const WORD: u8 = 1;
    pub(super) const UINT: u8 = 2;
    pub(super) const INT: u8 = 3;
    pub(super) const FLOAT: u8 = 4;
    pub(super) const BOOL: u8 = 5;
    pub(super) const STR: u8 = 6;
    pub(super) const BYTES: u8 = 7;
    pub(super) const NULL: u8 = 8;
    pub(super) const DURATION: u8 = 9;
    pub(super) const MAP_START: u8 = 10;
    pub(super) const MAP_END: u8 = 11;
    pub(super) const LIST_START: u8 = 12;
    pub(super) const LIST_END: u8 = 13;
}

/// Writes `v`'s events as bytes.
pub fn encode(v: &(impl Report + ?Sized)) -> Vec<u8> {
    let mut out = Vec::new();
    v.report(Sink::new(&mut |e| put(&mut out, e)));
    out
}

fn put_str(out: &mut Vec<u8>, t: u8, s: &[u8]) {
    out.push(t);
    out.extend_from_slice(&(s.len() as u64).to_le_bytes());
    out.extend_from_slice(s);
}

fn put(out: &mut Vec<u8>, e: Event<'_>) {
    match e {
        Event::Word(w) => put_str(out, tag::WORD, w.as_bytes()),
        Event::Uint(v) => {
            out.push(tag::UINT);
            out.extend_from_slice(&v.to_le_bytes());
        }
        Event::Int(v) => {
            out.push(tag::INT);
            out.extend_from_slice(&v.to_le_bytes());
        }
        Event::Float(v) => {
            out.push(tag::FLOAT);
            out.extend_from_slice(&v.to_le_bytes());
        }
        Event::Bool(v) => out.extend_from_slice(&[tag::BOOL, u8::from(v)]),
        Event::Str(s) => put_str(out, tag::STR, s.as_bytes()),
        Event::Text(a) => put_str(out, tag::STR, format!("{a}").as_bytes()),
        Event::Ordered { text, .. } => put_str(out, tag::STR, format!("{text}").as_bytes()),
        Event::Bytes(b) | Event::Pod { bytes: b, .. } => put_str(out, tag::BYTES, b),
        Event::Null => out.push(tag::NULL),
        Event::Duration(d) => {
            out.push(tag::DURATION);
            out.extend_from_slice(&d.as_nanos().to_le_bytes());
        }
        Event::Slot { chart, ordinal } => put_str(out, tag::STR, format!("{chart}#{ordinal}").as_bytes()),
        Event::MapStart => out.push(tag::MAP_START),
        Event::MapEnd => out.push(tag::MAP_END),
        Event::ListStart => out.push(tag::LIST_START),
        Event::ListEnd => out.push(tag::LIST_END),
        // `Event` is another crate's and may grow: the two crates are pinned to each other, so a
        // new kind is given its tag here in the same change; until then it crosses as its text.
        other => put_str(out, tag::STR, format!("{other:?}").as_bytes()),
    }
}

/// A value a child reported, as the test process reads it: it reports the child's events again,
/// and a scalar reads back through its typed accessor (`c.value().as_i64()`).
#[derive(Clone, PartialEq, Eq)]
pub struct ChildValue {
    bytes: Vec<u8>,
}

impl ChildValue {
    /// Returns the value whose events `bytes` encode, or `None` when they are not one whole
    /// value.
    pub fn decode(bytes: Vec<u8>) -> Option<Self> {
        let v = Self { bytes };
        let mut ok = true;
        v.replay(&mut |_| {}, &mut ok);
        ok.then_some(v)
    }
    /// Returns the value as an `i64` when the child reported one integer that fits (`5`, `-3`).
    #[must_use]
    pub fn as_i64(&self) -> Option<i64> {
        match self.only()? {
            Event::Int(v) => i64::try_from(v).ok(),
            Event::Uint(v) => i64::try_from(v).ok(),
            _ => None,
        }
    }
    /// Returns the value as a `u64` when the child reported one non-negative integer that fits.
    #[must_use]
    pub fn as_u64(&self) -> Option<u64> {
        match self.only()? {
            Event::Int(v) => u64::try_from(v).ok(),
            Event::Uint(v) => u64::try_from(v).ok(),
            _ => None,
        }
    }
    /// Returns the value as an `f64` when the child reported one float.
    #[must_use]
    pub fn as_f64(&self) -> Option<f64> {
        match self.only()? {
            Event::Float(v) => Some(v),
            _ => None,
        }
    }
    /// Returns the value as a `bool` when the child reported one.
    #[must_use]
    pub fn as_bool(&self) -> Option<bool> {
        match self.only()? {
            Event::Bool(v) => Some(v),
            _ => None,
        }
    }
    /// Returns the value as text when the child reported one string or word (a `String`, a
    /// `&str`, a unit enum variant).
    #[must_use]
    pub fn as_str(&self) -> Option<&str> {
        let mut r = Reader { b: &self.bytes };
        let e = r.event()?;
        if !r.b.is_empty() {
            return None;
        }
        match e {
            Event::Str(s) | Event::Word(s) => Some(s),
            _ => None,
        }
    }
    /// Returns whether the child reported nothing: `()`, or `None`.
    #[must_use]
    pub fn is_null(&self) -> bool {
        matches!(self.only(), Some(Event::Null))
    }
    /// Returns the value inside `Ok` when the child reported a `Result` that was `Ok`
    /// (`ok().and_then(|v| v.as_i64())` reads a verb's `io::Result<i64>`).
    #[must_use]
    pub fn ok(&self) -> Option<Self> {
        self.variant("Ok")
    }
    /// Returns the value inside `Err` when the child reported a `Result` that was `Err`.
    #[must_use]
    pub fn err(&self) -> Option<Self> {
        self.variant("Err")
    }
    /// The one scalar event the value is, if it is one.
    fn only(&self) -> Option<Event<'_>> {
        let mut r = Reader { b: &self.bytes };
        let e = r.event()?;
        r.b.is_empty().then_some(e)
    }
    /// The value of a one-entry map `{ <key>: value }`, as a `Result` reports itself.
    fn variant(&self, key: &str) -> Option<Self> {
        let mut r = Reader { b: &self.bytes };
        if !matches!(r.event()?, Event::MapStart) || !matches!(r.event()?, Event::Str(k) if k == key) {
            return None;
        }
        let inner = r.b.strip_suffix(&[tag::MAP_END])?;
        Self::decode(inner.to_vec())
    }
    /// Hands each event to `f`; `ok` is cleared at the first malformed byte, where it stops.
    fn replay(&self, f: &mut dyn FnMut(Event<'_>), ok: &mut bool) {
        let mut r = Reader { b: &self.bytes };
        while !r.b.is_empty() {
            let Some(e) = r.event() else {
                *ok = false;
                return;
            };
            f(e);
        }
    }
}

impl Report for ChildValue {
    fn report(&self, out: Sink<'_>) {
        let mut ok = true;
        self.replay(sink_events(out), &mut ok);
    }
}

/// Written in one line, as a scenario would: `{ Err: { kind: NotFound, errno: 2 } }`.
impl fmt::Debug for ChildValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (mut line, mut ok) = (Line::default(), true);
        self.replay(&mut |e| line.put(&e), &mut ok);
        f.write_str(&line.text)
    }
}

/// A value's events as one line of text.
#[derive(Default)]
struct Line {
    text: String,
    /// What each open map and list holds so far, and whether it is a map.
    open: Vec<(usize, bool)>,
}

impl Line {
    fn put(&mut self, e: &Event<'_>) {
        match e {
            Event::MapEnd => {
                let held = self.open.pop().map_or(0, |(held, _)| held);
                return self.text.push_str(if held > 0 { " }" } else { "}" });
            }
            Event::ListEnd => {
                self.open.pop();
                return self.text.push(']');
            }
            _ => {}
        }
        if let Some((held, map)) = self.open.last_mut() {
            self.text.push_str(match (*held, *map) {
                (0, true) => " ",
                (0, false) => "",
                (n, true) if n % 2 == 1 => ": ",
                _ => ", ",
            });
            *held += 1;
        }
        let shown = match e {
            Event::MapStart | Event::ListStart => {
                let map = matches!(e, Event::MapStart);
                self.open.push((0, map));
                return self.text.push(if map { '{' } else { '[' });
            }
            Event::Word(s) => String::from(*s),
            Event::Str(s) => {
                let key = self.open.last().is_some_and(|(held, map)| *map && held % 2 == 1);
                if key { String::from(*s) } else { format!("{s:?}") }
            }
            Event::Uint(n) => format!("{n}"),
            Event::Int(n) => format!("{n}"),
            Event::Float(n) => format!("{n}"),
            Event::Bool(b) => format!("{b}"),
            Event::Duration(d) => format!("{d:?}"),
            Event::Null => String::from("null"),
            other => format!("{other:?}"),
        };
        self.text.push_str(&shown);
    }
}

/// Reads events back from their bytes.
struct Reader<'a> {
    b: &'a [u8],
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        if self.b.len() < n {
            return None;
        }
        let (h, t) = self.b.split_at(n);
        self.b = t;
        Some(h)
    }
    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }
    fn len_bytes(&mut self) -> Option<&'a [u8]> {
        let n = usize::try_from(u64::from_le_bytes(self.array()?)).ok()?;
        self.take(n)
    }
    fn text(&mut self) -> Option<&'a str> {
        str::from_utf8(self.len_bytes()?).ok()
    }
    fn event(&mut self) -> Option<Event<'a>> {
        let [t] = self.array()?;
        Some(match t {
            tag::WORD => Event::Word(self.text()?),
            tag::UINT => Event::Uint(u128::from_le_bytes(self.array()?)),
            tag::INT => Event::Int(i128::from_le_bytes(self.array()?)),
            tag::FLOAT => Event::Float(f64::from_le_bytes(self.array()?)),
            tag::BOOL => Event::Bool(self.array::<1>()? != [0]),
            tag::STR => Event::Str(self.text()?),
            tag::BYTES => Event::Bytes(self.len_bytes()?),
            tag::NULL => Event::Null,
            tag::DURATION => {
                let ns = u128::from_le_bytes(self.array()?);
                Event::Duration(Duration::new(u64::try_from(ns / 1_000_000_000).ok()?, u32::try_from(ns % 1_000_000_000).ok()?))
            }
            tag::MAP_START => Event::MapStart,
            tag::MAP_END => Event::MapEnd,
            tag::LIST_START => Event::ListStart,
            tag::LIST_END => Event::ListEnd,
            _ => return None,
        })
    }
}
