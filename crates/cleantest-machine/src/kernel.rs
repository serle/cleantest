//! The model's kernel version: parsing a release string (`7.0.0-44-generic`) to its numbers.

use std::{fmt, str::FromStr};

use thiserror::Error;

/// A kernel release's leading numbers, `major.minor.patch`, with the text it came from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct KernelRelease {
    major: u32,
    minor: u32,
    patch: u32,
    text: String,
}

impl KernelRelease {
    /// Returns the release's numbers as `(major, minor, patch)`.
    #[must_use]
    pub const fn numbers(&self) -> (u32, u32, u32) {
        (self.major, self.minor, self.patch)
    }

    /// Returns the release text, as `uname -r` and `osrelease` show it.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// Returns `true` when the release is at least `major.minor`.
    #[must_use]
    pub fn at_least(&self, major: u32, minor: u32) -> bool {
        (self.major, self.minor) >= (major, minor)
    }
}

impl fmt::Display for KernelRelease {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

/// The refusal of a text that is no kernel release.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("`{text}` is not a kernel release (expected `7.0.0` or `7.0.0-44-generic`)")]
pub struct ParseReleaseError {
    text: String,
}

impl FromStr for KernelRelease {
    type Err = ParseReleaseError;

    /// Parses `7.0.0`, `7.0`, `7.0.0-44-generic` or `6.12.0+`: two or three dot-separated
    /// numbers, then anything after a non-digit.
    fn from_str(s: &str) -> Result<Self, ParseReleaseError> {
        let err = || ParseReleaseError { text: s.to_owned() };
        let numeric_end = s.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(s.len());
        let head = s[..numeric_end].trim_end_matches('.');
        let mut parts = head.split('.').map(|p| p.parse::<u32>().map_err(|_| err()));
        let major = parts.next().ok_or_else(err)??;
        let minor = parts.next().ok_or_else(err)??;
        let patch = parts.next().transpose()?.unwrap_or(0);
        if parts.next().is_some() {
            return Err(err());
        }
        Ok(Self {
            major,
            minor,
            patch,
            text: s.to_owned(),
        })
    }
}
