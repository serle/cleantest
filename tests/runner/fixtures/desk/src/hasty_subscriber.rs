//! The subscriber with the bug that the guide finds: it takes one read for one chain.

use std::{io, net::SocketAddr};

use worldports::{Net, Timestamp, World};
use worldports_host::Host;

use crate::chain::{Chain, SIZE, decoded};

/// A desk's line to one feed.
#[expect(missing_debug_implementations, reason = "a world's socket has none")]
pub struct HastySubscriber<W: World = Host> {
    world: W,
    line: <W::Net as Net>::TcpStream,
}

impl<W: World> HastySubscriber<W> {
    /// Calls `feed`.
    ///
    /// # Errors
    ///
    /// Returns the kernel's refusal.
    pub fn new(world: &W, feed: SocketAddr) -> io::Result<Self> {
        let line = world.net().tcp_connect_by(feed, &[], Timestamp::MAX)?.ok_or(io::ErrorKind::TimedOut)?;
        Ok(Self { world: world.clone(), line })
    }
    /// Waits for the next chain.
    ///
    /// # Errors
    ///
    /// Returns the kernel's refusal.
    pub fn next_chain(&self) -> io::Result<Chain> {
        let mut bytes = [0; SIZE];
        self.world.net().recv_by(&self.line, &mut bytes, Timestamp::MAX)?;
        Ok(decoded(&bytes))
    }
}
