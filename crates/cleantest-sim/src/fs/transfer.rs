//! The transfer faults on a file's calls: `short: <bytes>` cuts what one `read` or `write`
//! moves, as a kernel may, so the SUT's loop over a partial transfer is exercised.

use std::format;

use super::SimFile;
use crate::{points::Transfer, site};

impl SimFile {
    /// How many of `len` bytes the call may move: all of them, or a `short:` fault's count,
    /// journaled.
    pub(super) fn short(&self, call: &str, len: usize) -> usize {
        let since = self.fs.process.machine.since_run_began();
        match self
            .fs
            .process
            .machine
            .faults
            .fire_transfer(&self.fs.process.name, &format!("fs.{call}"), site::current(), Some(&self.path), since)
        {
            Some(Transfer::Short(n)) if n < len => {
                self.fs.process.journal.record_text("fs", call, format!("{} short {n} of {len}", self.path.display()));
                n
            }
            _ => len,
        }
    }
}
