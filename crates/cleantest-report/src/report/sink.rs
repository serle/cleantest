//! The `Sink` a value writes into, its `Map` and `List` builders, and `Bytes`.

use core::{
    any::{Any, type_name},
    cmp::Ordering,
    fmt,
    time::Duration,
};

#[cfg(feature = "serde")]
use serde::Serialize;
#[cfg(feature = "zerocopy")]
use zerocopy::{Immutable, IntoBytes};

use super::{Event, Report};
#[cfg(feature = "serde")]
use crate::serde_sink;
#[cfg(feature = "zerocopy")]
use crate::{PodFields, PodLayout};

/// Where a [`Report`] writes: one value, by consuming the sink.
///
/// A sink hands each [`Event`] to a closure. The runner builds one per comparison;
/// a test of a hand-written `Report` can build one to see what it writes.
#[must_use = "a Report writes exactly one value into its sink"]
pub struct Sink<'a> {
    pub(crate) f: &'a mut dyn FnMut(Event<'_>),
}

impl<'a> Sink<'a> {
    /// Creates a sink that hands every event to `f`.
    pub fn new(f: &'a mut dyn FnMut(Event<'_>)) -> Self {
        Self { f }
    }
    pub(crate) fn emit(self, e: Event<'_>) {
        (self.f)(e);
    }
    /// Writes a unit, or a fieldless variant: `Full`.
    pub fn word(self, w: &str) {
        self.emit(Event::Word(w));
    }
    /// Writes an unsigned integer.
    pub fn uint(self, v: u128) {
        self.emit(Event::Uint(v));
    }
    /// Writes a signed integer.
    pub fn int(self, v: i128) {
        self.emit(Event::Int(v));
    }
    /// Writes a float.
    pub fn float(self, v: f64) {
        self.emit(Event::Float(v));
    }
    /// Writes a boolean.
    pub fn bool(self, v: bool) {
        self.emit(Event::Bool(v));
    }
    /// Writes a string.
    pub fn str(self, v: &str) {
        self.emit(Event::Str(v));
    }
    /// Writes text from `format_args!`.
    pub fn text(self, v: fmt::Arguments<'_>) {
        self.emit(Event::Text(v));
    }
    /// Writes a value shown as its `Display` text and compared by its own `PartialEq`/`PartialOrd`.
    ///
    /// For a type whose order is not its text's (a version, `10.0 > 9.0`). A check against a
    /// value of the same type uses the type's order; ordering it against anything else is
    /// refused, naming the type.
    pub fn ordered<T: fmt::Display + PartialOrd + 'static>(self, v: &T) {
        fn cmp<T: PartialOrd + 'static>(a: &dyn Any, b: &dyn Any) -> Option<Ordering> {
            a.downcast_ref::<T>()?.partial_cmp(b.downcast_ref::<T>()?)
        }
        self.emit(Event::Ordered {
            text: format_args!("{v}"),
            value: v,
            cmp: cmp::<T>,
            type_name: type_name::<T>(),
        });
    }
    /// Writes bytes.
    pub fn bytes(self, v: &[u8]) {
        self.emit(Event::Bytes(v));
    }
    /// Writes nothing: a null.
    pub fn null(self) {
        self.emit(Event::Null);
    }
    /// Writes a span of time.
    pub fn duration(self, v: Duration) {
        self.emit(Event::Duration(v));
    }
    /// Writes a typed slot, `Chart#ordinal`.
    pub fn slot(self, chart: &'static str, ordinal: u32) {
        self.emit(Event::Slot { chart, ordinal });
    }
    /// Writes a Pod value, read through its layout (what `#[derive(PodFields)]` writes).
    #[cfg(feature = "zerocopy")]
    pub fn pod<T: PodFields + IntoBytes + Immutable + ?Sized>(self, v: &T) {
        let layout: &'static PodLayout = const { &T::POD_LAYOUT };
        self.emit(Event::Pod {
            bytes: v.as_bytes(),
            layout,
            type_name: type_name::<T>(),
        });
    }
    /// Writes a map, entry by entry: `out.map(|m| { m.entry("live", &self.live); })`.
    pub fn map(self, entries: impl FnOnce(&mut Map<'_>)) {
        (self.f)(Event::MapStart);
        let mut m = Map { f: &mut *self.f };
        entries(&mut m);
        (self.f)(Event::MapEnd);
    }
    /// Writes a list, item by item.
    pub fn list(self, items: impl FnOnce(&mut List<'_>)) {
        (self.f)(Event::ListStart);
        let mut l = List { f: &mut *self.f };
        items(&mut l);
        (self.f)(Event::ListEnd);
    }
    /// Writes a `serde::Serialize` value as serde writes it, enums in singleton-map form.
    ///
    /// This is what `#[derive(Report)] #[report(serde)]` writes; no blanket impl exists.
    #[cfg(feature = "serde")]
    pub fn serde<T: Serialize + ?Sized>(self, v: &T) {
        serde_sink::write(self.f, v);
    }
}

/// A map being written. Built only by [`Sink::map`].
pub struct Map<'s> {
    pub(crate) f: &'s mut dyn FnMut(Event<'_>),
}
impl Map<'_> {
    /// Writes the entry `key: value`.
    pub fn entry(&mut self, key: &str, value: &(impl Report + ?Sized)) -> &mut Self {
        (self.f)(Event::Str(key));
        value.report(Sink { f: &mut *self.f });
        self
    }
    /// Writes `key:` and a value written in place: what a derived enum's data variant writes.
    pub fn entry_with(&mut self, key: &str, value: impl FnOnce(Sink<'_>)) -> &mut Self {
        (self.f)(Event::Str(key));
        value(Sink { f: &mut *self.f });
        self
    }
    /// Writes an entry whose key is itself a value (a map keyed by integers, by slots).
    pub fn pair(&mut self, key: &(impl Report + ?Sized), value: &(impl Report + ?Sized)) -> &mut Self {
        key.report(Sink { f: &mut *self.f });
        value.report(Sink { f: &mut *self.f });
        self
    }
}

/// A list being written. Built only by [`Sink::list`].
pub struct List<'s> {
    pub(crate) f: &'s mut dyn FnMut(Event<'_>),
}
impl List<'_> {
    /// Writes the next item.
    pub fn item(&mut self, value: &(impl Report + ?Sized)) -> &mut Self {
        value.report(Sink { f: &mut *self.f });
        self
    }
}

/// Bytes reported as text when printable, as hex otherwise: `Bytes(&frame)`. A `&[u8]` alone
/// reports as a list of integers.
#[derive(Clone, Copy, Debug)]
pub struct Bytes<'a>(pub &'a [u8]);
impl Report for Bytes<'_> {
    fn report(&self, out: Sink<'_>) {
        out.bytes(self.0);
    }
}
