//! How many contracts of one SPX option the desk has bought.

use std::sync::atomic::Ordering::SeqCst;

use worldports::{Threads, World, prelude::*};
use worldports_host::Host;

type Counter<W> = <<W as World>::Threads as Threads>::Atomic<u32>;

/// A count that every thread of the desk adds to.
#[derive(Debug)]
pub struct Fills<W: World = Host> {
    contracts: Counter<W>,
}

impl<W: World> Fills<W> {
    /// Returns a count of none.
    pub fn new() -> Self {
        Self { contracts: Counter::<W>::new(0) }
    }
    /// Adds the contracts of one fill.
    pub fn add(&self, contracts: u32) {
        self.contracts.fetch_add(contracts, SeqCst);
    }
    /// Returns how many contracts were bought.
    pub fn total(&self) -> u32 {
        self.contracts.load(SeqCst)
    }
}

impl<W: World> Default for Fills<W> {
    fn default() -> Self {
        Self::new()
    }
}
