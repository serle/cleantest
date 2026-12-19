//! A reconnecting dialer for an SPX market-data line: it dials, and while the line is down it
//! waits `base`, then twice that, then twice again, up to a minute, between tries. A
//! synchronous worker: it blocks its thread between tries, on its world's clock.
use core::time::Duration;
use std::sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
};

use worldports::{Clock, World};
use worldports_host::Host;

/// The longest wait between tries, however long the line stays down.
pub const MAX_WAIT: Duration = Duration::from_secs(60);

/// The dialer. Clones share one count of tries, so a test can watch a worker's progress.
#[derive(Clone, Debug)]
pub struct Reconnect<W: World = Host> {
    w: W,
    base: Duration,
    tries: Arc<AtomicU32>,
}

impl Reconnect {
    /// Creates a dialer on the real machine, first waiting `base` between tries.
    #[must_use]
    pub fn new(base: Duration) -> Self {
        Self::in_world(Host, base)
    }
}

impl<W: World> Reconnect<W> {
    /// Creates a dialer in world `w`, first waiting `base` between tries.
    #[must_use]
    pub fn in_world(w: W, base: Duration) -> Self {
        Self { w, base, tries: Arc::default() }
    }
    /// Returns the tries so far.
    #[must_use]
    pub fn tries(&self) -> u32 {
        // A progress count: it publishes no other data, so no ordering is needed.
        self.tries.load(Ordering::Relaxed)
    }
    /// Dials until `dial` connects, backing off between tries, and returns the number of tries it took.
    pub fn run(&self, mut dial: impl FnMut() -> bool) -> u32 {
        let mut wait = self.base.min(MAX_WAIT);
        loop {
            let n = self.tries.fetch_add(1, Ordering::Relaxed) + 1;
            if dial() {
                return n;
            }
            let clock = self.w.clock();
            clock.sleep_by(clock.now() + wait);
            wait = wait.saturating_mul(2).min(MAX_WAIT);
        }
    }
}
