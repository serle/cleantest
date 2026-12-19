//! What the macros' expansions and the runner name of the report crate: hidden, with no semver
//! promise. `cleantest-contract` re-exports every item as its own `__private`.

#[cfg(feature = "serde")]
use core::fmt;
use core::{any::Any, time::Duration};

#[cfg(feature = "serde")]
use serde::{
    Deserialize, Deserializer,
    de::{self, IgnoredAny, MapAccess, Visitor},
};
use thiserror::Error;

use crate::{Event, Report, Sink, duration::parse, size};

#[cfg(feature = "std")]
mod probe;
#[cfg(feature = "std")]
pub use probe::ProbeWorld;
/// serde, as the code `#[sut]` writes names it, so a SUT's crate needs no serde of its own.
#[cfg(feature = "serde")]
pub use serde;
/// worldports, as the code `catalogue!` writes names it (an entry's `Call`).
#[cfg(feature = "std")]
pub use worldports;
#[cfg(feature = "serde")]
pub mod step_args;
#[cfg(feature = "serde")]
pub mod typestate;
pub use alloc::{boxed::Box, format, string::String, vec::Vec};

/// Returns the closure `sink` hands its events to: a value that replays events recorded
/// elsewhere (a child process's outcome, read back from its ring) writes each one through it.
pub fn sink_events<'a>(sink: Sink<'a>) -> &'a mut dyn FnMut(Event<'_>) {
    sink.f
}

/// Parses a duration in the duration grammar (`250ms`, `1.5s`, `2min`), for the runner and the
/// clock; a type reads its durations through `#[serde(with = "cleantest_contract::duration")]`.
///
/// # Errors
///
/// Returns a [`DurationError`] when `s` is not a number and one unit, uses `m` for minutes, is
/// not a whole number of nanoseconds, or is longer than `Duration::MAX`.
pub fn parse_duration(s: &str) -> Result<Duration, DurationError> {
    parse(s)
}

/// Parses a size in the one grammar of sizes (`512`, `4k`, `8GiB`), for the runner and the
/// world's declarations; `None` when `s` is no size, or one past `u64::MAX`.
#[must_use]
pub fn parse_size(s: &str) -> Option<u64> {
    size::parse(s)
}

/// How a size is written, as the refusal of a text that is none says it.
pub const SIZE_FORMS: &str = "write a whole number of bytes, or one with a unit: `4k`, `2m`, `8g`, `1t`, or `4KiB`, `2MiB`, `8GiB`, `1TiB` (powers of 1024)";

/// The traits whose derive shares their name, without the derive: `cleantest` re-exports these
/// beside the derives' entries that name the traits through it.
pub mod traits_only {
    pub use crate::{pod::PodFields, report::Report};
}

/// A value asked for its worlds.
pub struct Tie<'a, T>(pub &'a T);
/// The [`Tie`] probe's answer when the value holds no world it can name.
pub trait NoTie<'a> {
    /// Returns no worlds: the value holds none it can name.
    fn worlds(&self) -> Vec<&'a dyn Any>;
}
impl<'a, T> NoTie<'a> for Tie<'a, T> {
    fn worlds(&self) -> Vec<&'a dyn Any> {
        Vec::new()
    }
}
/// `sut:` of a world SUT with no configuration (`in_world(w)`): absent, null or `{}`.
#[cfg(feature = "serde")]
pub struct NoConfig;
#[cfg(feature = "serde")]
impl<'de> Deserialize<'de> for NoConfig {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> Visitor<'de> for V {
            type Value = NoConfig;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("nothing: `in_world(w)` takes no configuration, so `sut:` is absent or `{}`")
            }
            fn visit_unit<E: de::Error>(self) -> Result<NoConfig, E> {
                Ok(NoConfig)
            }
            fn visit_none<E: de::Error>(self) -> Result<NoConfig, E> {
                Ok(NoConfig)
            }
            fn visit_map<A: MapAccess<'de>>(self, mut m: A) -> Result<NoConfig, A::Error> {
                match m.next_key::<IgnoredAny>()? {
                    None => Ok(NoConfig),
                    Some(_) => Err(de::Error::custom("`in_world(w)` takes no configuration, so `sut:` is absent or `{}`")),
                }
            }
        }
        d.deserialize_any(V)
    }
}
/// What `in_world` returns: the start, or `Result<Self, E>` whose `E: Report` is the start's
/// refusal (an alias of `Result` included).
pub trait IntoStart<T> {
    /// Returns the start, or its refusal as a boxed report.
    fn into_start(self) -> Result<T, Box<dyn Report>>;
}
impl<T> IntoStart<T> for T {
    fn into_start(self) -> Result<T, Box<dyn Report>> {
        Ok(self)
    }
}
impl<T, E: Report + 'static> IntoStart<T> for Result<T, E> {
    fn into_start(self) -> Result<T, Box<dyn Report>> {
        self.map_err(|e| Box::new(e) as Box<dyn Report>)
    }
}
/// Said when a world SUT's `from_sut` runs outside a runner's build.
pub const NOT_BUILDING: &str = "a world SUT (one generic over `W: World`) is built by a scenario's runner from `sut:`, in the scenario's world; in code, build it with `in_world(s.world(), ..)`";

/// Why a text is not a duration; its `Display` is the words a load error carries.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum DurationError {
    /// Not a number and one unit of `ns`, `us`, `ms`, `s`, `min` or `h`.
    #[error("`{0}` is not a duration: write a number and one unit, ns, us, ms, s, min or h (`250ms`, `1.5s`, `2min`)")]
    NotADuration(String),
    /// A number of `m`, which is mebibytes: minutes are `min`.
    #[error("`{0}` is not a duration: minutes are `min` (`m` is mebibytes)")]
    Minutes(String),
    /// Not a whole number of nanoseconds (`1.5ns`).
    #[error("`{0}` is not a whole number of nanoseconds")]
    Fractional(String),
    /// Longer than `Duration::MAX`.
    #[error("`{0}` is longer than a duration can hold")]
    TooLong(String),
}
