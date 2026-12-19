//! How many contracts of one SPX option the desk has bought. This one loses some.

use std::sync::atomic::Ordering::SeqCst;

use worldports::{Threads, World, prelude::*};
use worldports_host::Host;

type Counter<W> = <<W as World>::Threads as Threads>::Atomic<u32>;

/// A count that every thread of the desk adds to.
#[derive(Debug)]
pub struct RacyFills<W: World = Host> {
    contracts: Counter<W>,
}

impl<W: World> RacyFills<W> {
    /// Returns a count of none.
    pub fn new() -> Self {
        Self { contracts: Counter::<W>::new(0) }
    }
    /// Adds the contracts of one fill.
    pub fn add(&self, contracts: u32) {
        let so_far = self.contracts.load(SeqCst);
        self.contracts.store(so_far + contracts, SeqCst);
    }
    /// Returns how many contracts were bought.
    pub fn total(&self) -> u32 {
        self.contracts.load(SeqCst)
    }
}

impl<W: World> Default for RacyFills<W> {
    fn default() -> Self {
        Self::new()
    }
}
