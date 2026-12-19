//! A market-data session that drops when the venue's heartbeats stop: connected while the last
//! heartbeat is within `gap` of now. Time comes only from its world's clock.
use core::time::Duration;

use worldports::{Clock, Timestamp, World};
use worldports_host::Host;

/// A heartbeat-watched session. Production writes `Session::new(gap)` and runs on the real
/// machine (`Host`); a test writes `Session::in_world(w, gap)` with its world.
#[derive(Debug)]
pub struct Session<W: World = Host> {
    w: W,
    gap: Duration,
    last: Timestamp,
}

impl Session {
    /// Creates a session on the real machine that has just heard from the venue, dropping after `gap`
    /// of silence.
    #[must_use]
    pub fn new(gap: Duration) -> Self {
        Self::in_world(Host, gap)
    }
}

impl<W: World> Session<W> {
    /// Creates a session in world `w` that has just heard from the venue, dropping after `gap` of
    /// silence.
    #[must_use]
    pub fn in_world(w: W, gap: Duration) -> Self {
        let last = w.clock().now();
        Self { w, gap, last }
    }
    /// Records a heartbeat from the venue.
    pub fn on_heartbeat(&mut self) {
        self.last = self.w.clock().now();
    }
    /// Returns `true` while the last heartbeat is within `gap` of now.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        self.w.clock().now() - self.last <= self.gap
    }
}
