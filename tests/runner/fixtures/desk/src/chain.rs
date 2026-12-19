//! The SPX option chain over TCP: a feed that sends it, and a subscriber that moves to the standby
//! when its feed is gone.

use std::{array, io, net::SocketAddr, time::Duration};

use worldports::{Net, Timestamp, World, prelude::*};
use worldports_host::Host;

/// How many strikes a chain has.
const STRIKES: usize = 1000;
pub(crate) const SIZE: usize = 4 * STRIKES;

/// What is bid for the call at each strike, in cents.
pub type Chain = [u32; STRIKES];

pub(crate) fn decoded(bytes: &[u8; SIZE]) -> Chain {
    array::from_fn(|n| u32::from_le_bytes(array::from_fn(|k| bytes[4 * n + k])))
}

/// Sends `chain` every 10 ms to the desk that calls `at`, and once it has left to the next one.
///
/// # Errors
///
/// Returns the kernel's refusal to listen.
pub fn serve<W: World>(world: &W, at: SocketAddr, chain: &Chain) -> io::Result<()> {
    let bytes = chain.map(u32::to_le_bytes);
    let listener = world.net().tcp_listen(at, 8, &[])?;
    loop {
        let Some((desk, _)) = world.net().tcp_accept_by(&listener, Timestamp::MAX)? else { continue };
        while send_all(world, &desk, bytes.as_flattened()).is_ok() {
            world.clock().sleep_by(world.clock().now() + Duration::from_millis(10));
        }
    }
}

fn send_all<W: World>(world: &W, desk: &<W::Net as Net>::TcpStream, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        let sent = world.net().send_by(desk, bytes, Timestamp::MAX)?.unwrap_or(0);
        bytes = &bytes[sent..];
    }
    Ok(())
}

/// A desk's line to whichever of its feeds answers.
#[expect(missing_debug_implementations, reason = "a world's socket has none")]
pub struct Subscriber<W: World = Host> {
    world: W,
    feeds: Vec<SocketAddr>,
    /// Which of them is called.
    at: usize,
    /// How long a feed may take over a chain.
    patience: Duration,
    line: Option<<W::Net as Net>::TcpStream>,
}

impl<W: World> Subscriber<W> {
    /// Subscribes to `feeds`, the one to call first first.
    pub fn new(world: &W, feeds: &[SocketAddr], patience: Duration) -> Self {
        Self {
            world: world.clone(),
            feeds: feeds.to_vec(),
            at: 0,
            patience,
            line: None,
        }
    }
    /// Waits for the next chain, and calls the next feed for as long as none comes.
    pub fn next_chain(&mut self) -> Chain {
        loop {
            if let Ok(chain) = self.read() {
                return chain;
            }
            self.line = None;
            self.at = (self.at + 1) % self.feeds.len();
            self.world.clock().sleep_by(self.world.clock().now() + Duration::from_millis(1));
        }
    }
    fn read(&mut self) -> io::Result<Chain> {
        let (net, until) = (self.world.net(), self.world.clock().now() + self.patience);
        if self.line.is_none() {
            self.line = net.tcp_connect_by(self.feeds[self.at], &[], until)?;
        }
        let line = self.line.as_ref().ok_or(io::ErrorKind::TimedOut)?;
        let (mut bytes, mut have) = ([0; SIZE], 0);
        while have < SIZE {
            match net.recv_by(line, &mut bytes[have..], until)? {
                Some(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Some(n) => have += n,
                None => return Err(io::ErrorKind::TimedOut.into()),
            }
        }
        Ok(decoded(&bytes))
    }
}
