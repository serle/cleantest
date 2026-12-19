//! The fixture's sites: a library's label for one call, which a release binary must not carry.

use std::io;

use worldports::{Fs, OpenOptions, World, WorldExt};
use worldports_host::Host;

worldports::sites! { zerocost.save: fs.sync_all }

/// Makes `path` durable through the labelled call, on `Host`.
pub fn save(path: &str) -> io::Result<()> {
    let f = Host.fs().open(path, OpenOptions::new().read(true))?;
    Host.at(sites::SAVE).sync_all(&f)
}
