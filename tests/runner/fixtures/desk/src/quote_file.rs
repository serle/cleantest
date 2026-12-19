//! The last quote of one SPX option, kept in a file that a reader never finds half written.

use std::io;

use worldports::{World, WorldExt, prelude::*};
use worldports_host::Host;

use crate::points;

/// A quote in a file.
#[derive(Debug)]
pub struct QuoteFile<W: World = Host> {
    world: W,
}

impl<W: World> QuoteFile<W> {
    /// Returns the desk's quote file in `world`.
    pub fn new(world: W) -> Self {
        Self { world }
    }
    /// Replaces the quote: written beside the old one, then renamed over it.
    ///
    /// # Errors
    ///
    /// Returns the error of the write or of the rename. The old quote is still there.
    pub fn save(&self, quote: &str) -> io::Result<()> {
        self.world.at(points::STAGE).write("/desk/quote.new", quote)?;
        self.world.at(points::PUBLISH).rename("/desk/quote.new", "/desk/quote")
    }
    /// Returns the quote last saved.
    ///
    /// # Errors
    ///
    /// Returns the error of reading the file.
    pub fn last(&self) -> io::Result<String> {
        self.world.fs().read_to_string("/desk/quote")
    }
}
