//! `Report` and its `Sink`: how a value writes itself as events, and where a check explains a failure.

use core::{any::Any, cmp::Ordering, fmt, time::Duration};

use crate::PodLayout;

mod impls;
mod sink;

pub use self::sink::{Bytes, List, Map, Sink};

/// Where a check writes why it failed: `write!(why, "…")`, which returns nothing to discard.
/// Any `fmt::Write` is one, so no allocator is needed.
pub type Detail<'w> = &'w mut dyn Explain;

/// What a [`Detail`] writes to: any `fmt::Write`, whose `write!` returns `()` (a failure to
/// write an explanation is not the check's failure). Sealed; nothing to implement.
pub trait Explain: explain::Sealed {
    /// Writes formatted text (what `write!` calls).
    fn write_fmt(&mut self, args: fmt::Arguments<'_>);
    /// Writes text.
    fn write_str(&mut self, s: &str);
}

pub(super) mod explain {
    use core::fmt::Write;

    pub trait Sealed {}
    impl<W: Write + ?Sized> Sealed for W {}
}

impl<W: fmt::Write + ?Sized> Explain for W {
    fn write_fmt(&mut self, args: fmt::Arguments<'_>) {
        let _ = fmt::Write::write_fmt(self, args);
    }
    fn write_str(&mut self, s: &str) {
        let _ = fmt::Write::write_str(self, s);
    }
}

/// A value a scenario can compare. It writes exactly one value into its [`Sink`].
///
/// Implemented here for the primitives, `str`, `Option`, `Result`, slices, arrays, tuples,
/// references, `core::time::Duration`, ranges and (with `alloc`/`std`) `String`, `Vec`, `Box`
/// and the maps, each generic over `T: Report`. A user type derives it: `#[derive(Report)]`, or
/// `#[derive(Report)] #[report(serde)]` for a type that already derives `Serialize`.
#[cfg_attr(
    feature = "alloc",
    diagnostic::on_unimplemented(
        message = "`{Self}` has no `Report`, so cleantest cannot check it",
        label = "needs `Report`",
        note = "derive it: `#[derive(Report)]` (a type that derives `Serialize` adds `#[report(serde)]`), or implement `Report` by hand",
        note = "a type of another crate cannot be given `Report` in yours: check what it shows (`expect(&x.to_string())`), or compare it with `assert_eq!`",
        note = "a type that derives `Report` and still has none derives another version's: the build holds two versions of `cleantest-contract` (`cargo tree -d` lists them), and every crate must depend on one"
    )
)]
#[cfg_attr(
    not(feature = "alloc"),
    diagnostic::on_unimplemented(
        message = "`{Self}` has no `Report`, so cleantest cannot check it",
        label = "needs `Report`",
        note = "derive it: `#[derive(Report)]`, or implement `Report` by hand",
        note = "`String`, `Vec`, `Box` and the maps report only with `cleantest-contract`' `alloc` feature (`std` for `HashMap`): a std crate keeps `std` on"
    )
)]
pub trait Report {
    /// Writes this value: exactly one call on `out`, which consumes it.
    fn report(&self, out: Sink<'_>);
}

/// One thing a [`Report`] writes. The runner turns the stream into its canonical value.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub enum Event<'a> {
    /// A unit, or a fieldless enum variant, by name: `Full`.
    Word(&'a str),
    /// An unsigned integer, compared exactly.
    Uint(u128),
    /// A signed integer, compared exactly.
    Int(i128),
    /// A float, compared exactly unless the expectation says `$approx`.
    Float(f64),
    /// A boolean.
    Bool(bool),
    /// A string.
    Str(&'a str),
    /// Text from `format_args!`, kept as a string: equal by its text; never ordered by it.
    Text(fmt::Arguments<'a>),
    /// A value shown as its text and compared by its own type's `PartialEq` and `PartialOrd`
    /// against a value of the same type ([`Sink::ordered`]).
    Ordered {
        /// Its text, as `Display` writes it.
        text: fmt::Arguments<'a>,
        /// The value itself, for a comparison with another of its type.
        value: &'a dyn Any,
        /// `PartialOrd::partial_cmp` of the type, on two values of it.
        cmp: fn(&dyn Any, &dyn Any) -> Option<Ordering>,
        /// The type's name, for messages.
        type_name: &'static str,
    },
    /// Bytes: shown as text when printable, as hex otherwise.
    Bytes(&'a [u8]),
    /// Nothing (`None`, `()`).
    Null,
    /// A span of time, compared by magnitude (`$lt: 100ms`).
    Duration(Duration),
    /// A typed slot, written `Chart#ordinal`: never a bare integer.
    Slot {
        /// The chart's name.
        chart: &'static str,
        /// The slot's ordinal.
        ordinal: u32,
    },
    /// A Pod value: its bytes, read through its layout.
    Pod {
        /// The value's bytes.
        bytes: &'a [u8],
        /// How they read.
        layout: &'static PodLayout,
        /// The type's name, for messages.
        type_name: &'static str,
    },
    /// A map starts; then key, value, key, value, …; then [`Event::MapEnd`].
    MapStart,
    /// The map ends.
    MapEnd,
    /// A list starts; then each item; then [`Event::ListEnd`].
    ListStart,
    /// The list ends.
    ListEnd,
}
