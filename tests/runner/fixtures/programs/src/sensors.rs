//! A debounce filter for sensor alarms.
use cleantest_contract::Report;
use serde::Deserialize;
use thiserror::Error;

/// A reading at `at` milliseconds.
#[derive(Clone, Copy, Debug)]
pub struct Reading {
    /// The reading's time, in ms since the filter started.
    pub at: u64,
    /// The temperature, in degrees Celsius.
    pub celsius: f64,
}

/// A debounce filter: an alarm at most once per window. Built through its builder.
#[derive(Debug, Deserialize)]
#[serde(try_from = "DebounceBuilder")]
pub struct Debounce {
    window_ms: u64,
    last: Option<u64>,
    suppressed: u32,
}

/// Why a debounce filter was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error, Report)]
#[non_exhaustive]
pub enum DebounceError {
    /// The window is zero, so no reading could ever be suppressed.
    #[error("window_ms must be at least 1")]
    ZeroWindow,
}

/// A builder of [`Debounce`]: every setting optional, checked at `build`.
#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DebounceBuilder {
    window_ms: Option<u64>,
}
impl DebounceBuilder {
    /// Sets the window, in ms (default 100).
    pub fn window_ms(&mut self, ms: u64) -> &mut Self {
        self.window_ms = Some(ms);
        self
    }
    /// Builds the filter.
    ///
    /// # Errors
    ///
    /// [`DebounceError::ZeroWindow`] for a window of 0 ms.
    pub fn build(&self) -> Result<Debounce, DebounceError> {
        match self.window_ms.unwrap_or(100) {
            0 => Err(DebounceError::ZeroWindow),
            w => Ok(Debounce {
                window_ms: w,
                last: None,
                suppressed: 0,
            }),
        }
    }
}
impl TryFrom<DebounceBuilder> for Debounce {
    type Error = DebounceError;
    fn try_from(b: DebounceBuilder) -> Result<Self, DebounceError> {
        b.build()
    }
}
impl Debounce {
    /// Returns a builder with every setting unset.
    #[must_use]
    pub fn builder() -> DebounceBuilder {
        DebounceBuilder::default()
    }
    /// Returns an alarm at `r.at`, unless one fired within the window before it.
    ///
    /// A reading older than the last alarm (one that arrives out of order) is suppressed: an
    /// alarm has already fired after it.
    pub fn offer(&mut self, r: Reading) -> Option<u64> {
        match self.last {
            Some(l) if r.at.saturating_sub(l) < self.window_ms => {
                self.suppressed += 1;
                None
            }
            _ => {
                self.last = Some(r.at);
                Some(r.at)
            }
        }
    }
    /// Returns how many readings were suppressed.
    #[must_use]
    pub fn suppressed(&self) -> u32 {
        self.suppressed
    }
}
