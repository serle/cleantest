//! `Report` for the `core` types: the scalars, references, `Option` and `Result`, slices, cells,
//! ranges, tuples, and the clock's `Timestamp` and `WallTime`.

use core::{
    cell::{Cell, RefCell},
    cmp::{Ordering, Reverse},
    convert::Infallible,
    fmt,
    marker::PhantomData,
    net::{IpAddr, SocketAddr},
    num::{NonZeroI8, NonZeroI16, NonZeroI32, NonZeroI64, NonZeroI128, NonZeroIsize, NonZeroU8, NonZeroU16, NonZeroU32, NonZeroU64, NonZeroU128, NonZeroUsize, Wrapping},
    ops::{Range, RangeInclusive},
    str::from_utf8,
    time::Duration,
};

use worldports::{Timestamp, WallTime};

use crate::{Event, Report, Sink};

macro_rules! uints { ($($t:ty)*) => { $(impl Report for $t { fn report(&self, out: Sink<'_>) { out.uint(u128::from(*self)); } })* } }
macro_rules! ints { ($($t:ty)*) => { $(impl Report for $t { fn report(&self, out: Sink<'_>) { out.int(i128::from(*self)); } })* } }
uints!(u8 u16 u32 u64 u128);
ints!(i8 i16 i32 i64 i128);
impl Report for usize {
    fn report(&self, out: Sink<'_>) {
        out.uint(*self as u128);
    }
}
impl Report for isize {
    fn report(&self, out: Sink<'_>) {
        out.int(*self as i128);
    }
}
macro_rules! nonzero { ($($t:ty)*) => { $(impl Report for $t { fn report(&self, out: Sink<'_>) { self.get().report(out); } })* } }
nonzero!(NonZeroU8 NonZeroU16 NonZeroU32 NonZeroU64 NonZeroUsize NonZeroI32 NonZeroI64);
impl Report for f32 {
    fn report(&self, out: Sink<'_>) {
        out.float(f64::from(*self));
    }
}
impl Report for f64 {
    fn report(&self, out: Sink<'_>) {
        out.float(*self);
    }
}
impl Report for bool {
    fn report(&self, out: Sink<'_>) {
        out.bool(*self);
    }
}
impl Report for char {
    fn report(&self, out: Sink<'_>) {
        out.str(self.encode_utf8(&mut [0; 4]));
    }
}
impl Report for str {
    fn report(&self, out: Sink<'_>) {
        out.str(self);
    }
}
impl Report for () {
    fn report(&self, out: Sink<'_>) {
        out.null();
    }
}
impl Report for Infallible {
    fn report(&self, _: Sink<'_>) {
        match *self {}
    }
}
impl<T: ?Sized> Report for PhantomData<T> {
    fn report(&self, out: Sink<'_>) {
        out.null();
    }
}
impl Report for Ordering {
    fn report(&self, out: Sink<'_>) {
        out.word(match self {
            Self::Less => "Less",
            Self::Equal => "Equal",
            Self::Greater => "Greater",
        });
    }
}
impl Report for NonZeroU128 {
    fn report(&self, out: Sink<'_>) {
        self.get().report(out);
    }
}
impl Report for NonZeroI8 {
    fn report(&self, out: Sink<'_>) {
        self.get().report(out);
    }
}
impl Report for NonZeroI16 {
    fn report(&self, out: Sink<'_>) {
        self.get().report(out);
    }
}
impl Report for NonZeroI128 {
    fn report(&self, out: Sink<'_>) {
        self.get().report(out);
    }
}
impl Report for NonZeroIsize {
    fn report(&self, out: Sink<'_>) {
        self.get().report(out);
    }
}
impl Report for IpAddr {
    fn report(&self, out: Sink<'_>) {
        out.text(format_args!("{self}"));
    }
}
impl Report for SocketAddr {
    fn report(&self, out: Sink<'_>) {
        out.text(format_args!("{self}"));
    }
}
impl<T: Report> Report for Reverse<T> {
    fn report(&self, out: Sink<'_>) {
        self.0.report(out);
    }
}
impl Report for Duration {
    fn report(&self, out: Sink<'_>) {
        out.duration(*self);
    }
}
impl Report for fmt::Arguments<'_> {
    fn report(&self, out: Sink<'_>) {
        out.text(*self);
    }
}
impl<T: Report + ?Sized> Report for &T {
    fn report(&self, out: Sink<'_>) {
        (**self).report(out);
    }
}
impl<T: Report + ?Sized> Report for &mut T {
    fn report(&self, out: Sink<'_>) {
        (**self).report(out);
    }
}
/// `None` reports as null and `Some(v)` as `v`; a `Some` whose `v` reports null (`Some(())`,
/// `Some(None)`) keeps its marker, `{ Some: null }`, so it is never read as `None`.
impl<T: Report> Report for Option<T> {
    fn report(&self, out: Sink<'_>) {
        match self {
            Some(v) if reports_null(v) => out.map(|m| {
                m.entry_with("Some", |o| o.null());
            }),
            Some(v) => v.report(out),
            None => out.null(),
        }
    }
}

/// Whether `v` reports as null and nothing else.
fn reports_null<T: Report + ?Sized>(v: &T) -> bool {
    let (mut first, mut n) = (false, 0u32);
    v.report(Sink::new(&mut |e| {
        n += 1;
        first = n == 1 && matches!(e, Event::Null);
    }));
    first && n == 1
}
/// `Ok(v)` reports as `{ Ok: v }` and `Err(e)` as `{ Err: e }`: a `Result` compared as a value.
/// (A verb's `Result` is not compared this way: `Err` is its refusal, `Ok(v)` its `out:`.)
impl<T: Report, E: Report> Report for Result<T, E> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            match self {
                Ok(v) => m.entry("Ok", v),
                Err(e) => m.entry("Err", e),
            };
        });
    }
}
impl<T: Report> Report for [T] {
    fn report(&self, out: Sink<'_>) {
        out.list(|l| {
            for v in self {
                l.item(v);
            }
        });
    }
}
impl<T: Report, const N: usize> Report for [T; N] {
    fn report(&self, out: Sink<'_>) {
        self.as_slice().report(out);
    }
}
/// Reports the value inside (a copy of it: `Cell` lends no reference).
impl<T: Report + Copy> Report for Cell<T> {
    fn report(&self, out: Sink<'_>) {
        self.get().report(out);
    }
}
/// Reports the value inside; while it is mutably borrowed (a step in flight, a task holding
/// `borrow_mut()` at a checkpoint), reports the word `<borrowed>`, never panics.
impl<T: Report> Report for RefCell<T> {
    fn report(&self, out: Sink<'_>) {
        match self.try_borrow() {
            Ok(v) => v.report(out),
            Err(_) => out.word("<borrowed>"),
        }
    }
}
impl<T: Report> Report for Wrapping<T> {
    fn report(&self, out: Sink<'_>) {
        self.0.report(out);
    }
}
impl<T: Report> Report for Range<T> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("start", &self.start).entry("end", &self.end);
        });
    }
}
impl<T: Report> Report for RangeInclusive<T> {
    fn report(&self, out: Sink<'_>) {
        out.map(|m| {
            m.entry("start", self.start()).entry("end", self.end());
        });
    }
}
macro_rules! tuples {
    ($(($($n:tt $t:ident),+))*) => {$(
        impl<$($t: Report),+> Report for ($($t,)+) {
            fn report(&self, out: Sink<'_>) {
                out.list(|l| { $(l.item(&self.$n);)+ });
            }
        }
    )*};
}
tuples!((0 A) (0 A, 1 B) (0 A, 1 B, 2 C) (0 A, 1 B, 2 C, 3 D) (0 A, 1 B, 2 C, 3 D, 4 E) (0 A, 1 B, 2 C, 3 D, 4 E, 5 F)
        (0 A, 1 B, 2 C, 3 D, 4 E, 5 F, 6 G) (0 A, 1 B, 2 C, 3 D, 4 E, 5 F, 6 G, 7 H));

/// An instant of the step-free clock reports as its text, the time since the clock's start
/// (`t+12.5s`), which YAML compares as a string.
impl Report for Timestamp {
    fn report(&self, out: Sink<'_>) {
        shown(self, out);
    }
}

/// A calendar time reports as its RFC 3339 text, so YAML compares it with `2026-12-04T16:00:00Z`.
impl Report for WallTime {
    fn report(&self, out: Sink<'_>) {
        shown(self, out);
    }
}

/// Reports a time's `Display` text, written into a buffer on the stack.
fn shown(time: &dyn fmt::Display, out: Sink<'_>) {
    let mut buf = [0u8; 40];
    let mut w = Buf(&mut buf, 0);
    let _ = fmt::write(&mut w, format_args!("{time}"));
    let n = w.1;
    out.str(from_utf8(&buf[..n]).unwrap_or_default());
}

struct Buf<'a>(&'a mut [u8], usize);
impl fmt::Write for Buf<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.1 + s.len();
        self.0.get_mut(self.1..end).ok_or(fmt::Error)?.copy_from_slice(s.as_bytes());
        self.1 = end;
        Ok(())
    }
}
