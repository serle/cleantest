//! The compositor's conformance cases, judged by the same code on the simulated compositor and on
//! the one that runs the user's desktop.
//!
//! [`Suite::quiet`] opens no window. [`Suite::in_a_window`] opens one window, shows pictures in it
//! for some seconds, and needs nobody's hands, though a person may use them meanwhile.
//!
//! The pictures are the caller's ([`Pictures`]): [`SimPictures`] in a simulated world, and a
//! GPU's own on a real desktop, whose compositor takes nothing else.

mod bench;
mod pictures;
mod quiet;
mod window;

use cleantest_conformance::{RigError, Stop, SuiteReport, from_yaml};
use serde::Deserialize;
use worldports::World;

pub use pictures::{Picture, Pictures, SimPicture, SimPictures};

/// What a case answers.
type Case = Result<(), Stop>;

/// What is known of the compositor beforehand.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Rig {
    /// Whether it calls every window tiled, as `cosmic-comp` does. Without it nothing is judged.
    pub tiled: Option<bool>,
    /// What a window that stops being maximised is told.
    pub restores: Restores,
}

/// What a window that stops being maximised or fullscreen is told, where it draws its old size
/// half a second later and not at once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Restores {
    /// Its old size, and no other after that.
    #[default]
    ForGood,
    /// Its old size first, and then perhaps the monitor's.
    ///
    /// `cosmic-comp` (0681eaf6) does this. Its panel changes height by steps when a window stops
    /// being maximised; at each step `FloatingLayout::recalculate` tells every window the size of
    /// its last picture as a new one, which for a window that has not drawn since is still the
    /// monitor's. A program that draws at once keeps its old size; one that did not can lose it, if
    /// the panel moves before its picture, and gets it back by `Window::set_size` and a picture.
    /// That is what the cases then check.
    ///
    /// The size so brought back outlasts the next maximise, which remembers the window's last
    /// picture. The next fullscreen can lose it again: it remembers the size the window was last told
    /// (`FloatingLayout::unmap`), which after any `set_size` can be an older one. The program then
    /// asks for its size once more. No event warns it: a size told twice is no news to
    /// `devlib-wayland`, whose event has the size the program set.
    AtFirst,
}

impl Rig {
    /// Reads a rig from YAML, in the shape of this type.
    ///
    /// # Errors
    ///
    /// YAML that does not parse, or a key this type does not have; the message names it.
    pub fn from_yaml(text: &str) -> Result<Self, RigError> {
        from_yaml(text)
    }
}

/// The conformance cases over one rig.
#[derive(Clone, Debug, Default)]
pub struct Suite {
    rig: Rig,
}

impl Suite {
    /// The suite over `rig`.
    #[must_use]
    pub const fn new(rig: Rig) -> Self {
        Self { rig }
    }

    /// Runs the cases that open no window.
    pub fn quiet<W: World>(&self, w: &W, pictures: &impl Pictures<W>) -> SuiteReport {
        let mut report = SuiteReport::default();
        quiet::run(w, pictures, &mut report);
        report
    }

    /// Runs the cases that open a window: most in one, and then those of [`Suite::restores`]. A
    /// window that cannot be had is the report's entry `window`.
    pub fn in_a_window<W: World>(&self, w: &W, pictures: &impl Pictures<W>) -> SuiteReport {
        let mut report = SuiteReport::default();
        window::run(w, pictures, &self.rig, &mut report);
        window::restores(w, pictures, &self.rig, &mut report);
        report
    }

    /// Runs the cases of a window that is maximised, fullscreen, and one after the other, and gets
    /// its size back. Each has a window of its own, since a compositor may remember the last case's.
    pub fn restores<W: World>(&self, w: &W, pictures: &impl Pictures<W>) -> SuiteReport {
        let mut report = SuiteReport::default();
        window::restores(w, pictures, &self.rig, &mut report);
        report
    }
}

fn failed(what: impl Into<String>) -> Stop {
    Stop::Failed(what.into())
}

/// Fails the case unless `holds`.
fn ensure(holds: bool, what: impl FnOnce() -> String) -> Case {
    if holds { Ok(()) } else { Err(failed(what())) }
}
