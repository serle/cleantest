//! The one duration grammar: a number and one unit, `ns`, `us`, `ms`, `s`, `min` or `h`
//! (`250ms`, `1.5s`, `2min`).
//!
//! `m` is never minutes: in a scenario it is mebibytes (`2m` is a
//! size), so `2m` is refused here with a hint. The runner reads every duration key and operand
//! with it, and a type's own config reads its durations with it too, so `sut: { latency: 250ms }`
//! and `expect: { latency: { $lt: 1s } }` read one grammar:
//!
//! ```
//! # extern crate cleantest_report as cleantest_contract;
//! # use core::time::Duration;
//! #[derive(serde::Deserialize)]
//! pub struct Gateway {
//!     #[serde(with = "cleantest_contract::duration")]
//!     latency: Duration,
//! }
//!
//! assert_eq!(cleantest_contract::duration::show(Duration::from_millis(1500)), "1500ms");
//! ```

use alloc::{borrow::ToOwned, format, string::String};
#[cfg(feature = "serde")]
use core::fmt;
use core::time::Duration;

#[cfg(feature = "serde")]
use serde::{
    Deserializer, Serializer,
    de::{self, Visitor},
};

use crate::__private::DurationError;

const UNITS: [(&str, u128); 6] = [("h", 3_600_000_000_000), ("min", 60_000_000_000), ("s", 1_000_000_000), ("ms", 1_000_000), ("us", 1_000), ("ns", 1)];

/// Reads a duration: `250ms`, `1.5s`, `2min`. The runner's own call (`__private::parse_duration`);
/// a type reads its durations through `#[serde(with = "cleantest_contract::duration")]`.
///
/// Every `Duration` up to `Duration::MAX` reads.
///
/// # Errors
/// A text that is not a number and one unit (with a hint for `m`), not a whole number of
/// nanoseconds, or longer than `Duration::MAX`.
pub(crate) fn parse(s: &str) -> Result<Duration, DurationError> {
    let bad = || DurationError::NotADuration(s.to_owned());
    let split = s.find(|c: char| !(c.is_ascii_digit() || c == '.')).ok_or_else(bad)?;
    let (num, unit) = s.split_at(split);
    let size = match UNITS.iter().find(|(u, _)| *u == unit) {
        Some((_, n)) => *n,
        None if unit == "m" => return Err(DurationError::Minutes(s.to_owned())),
        None => return Err(bad()),
    };
    let (whole, frac) = num.split_once('.').unwrap_or((num, ""));
    if whole.is_empty() || (num.contains('.') && frac.is_empty()) || frac.contains('.') {
        return Err(bad());
    }
    let scale = 10u128.checked_pow(u32::try_from(frac.len()).map_err(|_| bad())?).ok_or_else(bad)?;
    let digits: u128 = format!("{whole}{frac}").parse().map_err(|_| bad())?;
    let total = digits.checked_mul(size).ok_or_else(bad)?;
    if total % scale != 0 {
        return Err(DurationError::Fractional(s.to_owned()));
    }
    let nanos = total / scale;
    let secs = u64::try_from(nanos / 1_000_000_000).map_err(|_| DurationError::TooLong(s.to_owned()))?;
    let sub = u32::try_from(nanos % 1_000_000_000).map_err(|_| bad())?;
    Ok(Duration::new(secs, sub))
}

/// Writes a duration in its largest exact unit, as an integer: `2s`, `1500ms`, `3min`, `0s`.
/// Every `Duration`, up to `Duration::MAX`, reads back through the same grammar as the same duration.
#[must_use]
pub fn show(d: Duration) -> String {
    let n = d.as_nanos();
    if n == 0 {
        return "0s".into();
    }
    // Every line of a world's journal shows its time: what fits in a word is divided as one.
    if let Ok(n) = u64::try_from(n) {
        let fits = |size: u128| u64::try_from(size).is_ok_and(|size| n.is_multiple_of(size));
        let (unit, size) = UNITS.iter().find(|(_, size)| fits(*size)).copied().unwrap_or(("ns", 1));
        return format!("{}{unit}", n / u64::try_from(size).unwrap_or(1));
    }
    let (unit, size) = UNITS.iter().find(|(_, size)| n.is_multiple_of(*size)).copied().unwrap_or(("ns", 1));
    format!("{}{unit}", n / size)
}

/// Reads a `Duration` field's text, `250ms`, `1.5s`, `2min` (a number and one unit), for
/// `#[serde(with = "cleantest_contract::duration")]`.
///
/// # Errors
///
/// Returns `D`'s error when the text is not a duration; the message names why.
#[cfg(feature = "serde")]
pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Duration, D::Error> {
    struct V;
    impl Visitor<'_> for V {
        type Value = Duration;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("a duration, a number and one unit (`250ms`, `2min`)")
        }
        fn visit_str<E: de::Error>(self, s: &str) -> Result<Duration, E> {
            parse(s).map_err(E::custom)
        }
    }
    d.deserialize_str(V)
}

/// Writes a `Duration` field as [`deserialize`] reads it, for a type that also derives
/// `Serialize`.
///
/// # Errors
///
/// Returns the serializer's error when it cannot write the text.
#[cfg(feature = "serde")]
pub fn serialize<S: Serializer>(d: &Duration, s: S) -> Result<S::Ok, S::Error> {
    s.serialize_str(&show(*d))
}
