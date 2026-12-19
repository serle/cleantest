//! A library that links the world and not cleantest: a quote log, generic over its world, whose
//! two calls carry site labels.
//!
//! A fixture crate: `cargo xtask prod-graph` checks that its production graph holds `worldports`
//! and no `cleantest*` crate, and that its release library holds no cleantest symbol and no site
//! table, while its tests drive it on `SimWorld`.

use std::{io, path::PathBuf};

use worldports::{Fs, OpenOptions, World, WorldExt};
use worldports_host::Host;

worldports::sites! { quotes.record: fs.write, quotes.seal: fs.sync_all }

/// The last mark of one option series, kept in a file and made durable on every write.
#[derive(Debug, Clone)]
pub struct QuoteLog<W: World = Host> {
    world: W,
    path: PathBuf,
}

impl<W: World> QuoteLog<W> {
    /// Returns a log kept at `path` in `world`.
    pub fn new(world: W, path: impl Into<PathBuf>) -> Self {
        Self { world, path: path.into() }
    }

    /// Replaces the log's mark with `series` at `mark`, and makes it durable.
    ///
    /// # Errors
    ///
    /// Returns the error of the write (`quotes.record`), of opening the file, or of the sync
    /// (`quotes.seal`). After a failed sync the mark may be in the file but not on disk.
    pub fn record(&self, series: &str, mark: f64) -> io::Result<()> {
        self.world.at(sites::RECORD).write(&self.path, format!("{series} {mark}\n"))?;
        let file = self.world.fs().open(&self.path, OpenOptions::new().read(true))?;
        self.world.at(sites::SEAL).sync_all(&file)
    }

    /// Returns the log's mark, as recorded.
    ///
    /// # Errors
    ///
    /// Returns the error of reading the file, `NotFound` before the first record.
    pub fn last(&self) -> io::Result<String> {
        self.world.fs().read_to_string(&self.path)
    }
}
