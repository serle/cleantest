//! `ReportedLeak`: a resource the program said it left behind, kept in the world until a test
//! takes it.

use core::{fmt, panic::Location};
use std::string::String;

/// A resource the world did not make and its owner could not release, as the program reported it
/// with `os.report_leak`: what it is, why it stays, and where it was reported.
///
/// The world's end fails the test with every report no test took with `w.take_leaks()`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportedLeak {
    what: &'static str,
    why: String,
    site: &'static Location<'static>,
}

impl ReportedLeak {
    pub(crate) const fn new(what: &'static str, why: String, site: &'static Location<'static>) -> Self {
        Self { what, why, site }
    }
    /// Returns the resource's type: `ibv_pd`.
    #[must_use]
    pub const fn what(&self) -> &'static str {
        self.what
    }
    /// Returns which one it was and what stopped its release.
    #[must_use]
    pub fn why(&self) -> &str {
        &self.why
    }
}

impl fmt::Display for ReportedLeak {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the program reported a leaked `{}` at {}: {}", self.what, self.site, self.why)
    }
}
