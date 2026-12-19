//! What the compositor saw of the program, for a test to look at ([`Seen`]).

use core::fmt;
use std::collections::BTreeMap;

use worldports::Timestamp;

/// One commit with a picture.
#[derive(Clone, Debug, PartialEq)]
#[non_exhaustive]
pub struct FrameSeen {
    /// Its place in the count, from 1, over the compositor's life.
    pub number: u32,
    /// The window's program.
    pub app: String,
    /// The picture's size in pixels.
    pub picture: [i32; 2],
    /// The size the window has with it, in the window's units.
    pub size: [i32; 2],
    /// The part of the picture that is shown, in pixels: x, y, width, height. `None` for all.
    pub part: Option<[f64; 4]>,
    /// How many changed rectangles it named.
    pub damage: u32,
    /// When it was committed.
    pub committed: Timestamp,
    /// When its drawing was seen to be done.
    pub drawn: Option<Timestamp>,
    /// When it was first on the screen.
    pub shown: Option<Timestamp>,
    /// When the program was given the picture back.
    pub released: Option<Timestamp>,
}

/// A protocol error that ended a connection.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Refused {
    /// The interface of the object it was about.
    pub interface: &'static str,
    /// The error's number there.
    pub code: u32,
    /// What the program did.
    pub why: String,
}

/// What a compositor saw.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct Seen {
    /// Every commit with a picture.
    pub frames: Vec<FrameSeen>,
    /// What the program did that no compositor may be relied on to bear: a write into a picture
    /// on loan. And what is wrong with the script: a step whose window was not there.
    pub findings: Vec<String>,
    /// The protocol errors the program was sent for its own requests.
    pub refused: Vec<Refused>,
    /// How often each request came: `wl_surface.commit`.
    pub requests: BTreeMap<String, u32>,
    /// Each cursor the program chose, by the protocol's number.
    pub cursors: Vec<u32>,
    /// How many connections were made.
    pub connections: u32,
}

impl Seen {
    /// How often a request came (`wl_surface.commit`).
    #[must_use]
    pub fn count(&self, request: &str) -> u32 {
        self.requests.get(request).copied().unwrap_or(0)
    }

    /// Checks that nothing was found, and that nothing was refused.
    ///
    /// # Panics
    ///
    /// Where something was, with all of it.
    #[track_caller]
    pub fn assert_clean(&self) {
        assert!(self.findings.is_empty() && self.refused.is_empty(), "the compositor found\n{self}");
    }
}

/// The findings and the refusals, a line each.
impl fmt::Display for Seen {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for finding in &self.findings {
            writeln!(f, "{finding}")?;
        }
        for Refused { interface, code, why } in &self.refused {
            writeln!(f, "refused: {interface}, code {code}: {why}")?;
        }
        Ok(())
    }
}
