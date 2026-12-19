//! libctquote, simulated: its fakes, the keys a scenario gives it, and the block that says so,
//! linked into a test binary that turns on this crate's `sim` feature.
//!
//! ```yaml
//! world:
//!   libraries:
//!     libctquote.so.1: { version: 4 }     # `cq_version` answers 4
//! ```

pub mod quote;

use std::ffi::CString;

use cleantest_sim::provider::{Accepted, KeysError, library_fakes};
use serde::Deserialize;

use self::quote::{cq_close, cq_count, cq_mid, cq_open, cq_post, cq_version};

/// What a scenario may say of libctquote.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct QuoteKeys {
    /// The version `cq_version` answers; 3 when left out.
    #[serde(default)]
    pub version: Option<i32>,
}

/// Judges the keys: a version is 1 or more, and names the file the library is mapped from.
///
/// # Errors
///
/// [`KeysError`] naming `version` when it is below 1.
pub fn check(keys: &QuoteKeys) -> Result<Accepted, KeysError> {
    match keys.version {
        None => Ok(Accepted::as_declared()),
        Some(v) if v >= 1 => match CString::new(format!("libctquote.so.1.{v}")) {
            Ok(file) => Ok(Accepted::mapped_from(file)),
            Err(_) => Ok(Accepted::as_declared()),
        },
        Some(v) => Err(KeysError::new("version", format!("libctquote has no version {v}: its versions count from 1"))),
    }
}

/// Whether the host has the feed card libctquote's real build reads: no host has, so a scenario
/// that requires it is skipped.
fn has_feed_hardware() -> bool {
    false
}

library_fakes! {
    /// libctquote, simulated: every function of its header but `cq_reset`.
    name: PROVIDERS,
    "libctquote.so.1": {
        keys: QuoteKeys,
        check: check,
        fakes: [cq_version, cq_open, cq_post, cq_mid, cq_count, cq_close],
    },
    calls: [crate::quote::CALLS],
    probes: { ctquote_feed: has_feed_hardware },
}
