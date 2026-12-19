//! Numbered SPX quotes over UDP: the receiver tells which numbers never came.

use std::{io, net::SocketAddr, time::Duration};

use worldports::{Interest, Net, World, prelude::*};
use worldports_host::Host;

type Socket<W> = <<W as World>::Net as Net>::UdpSocket;

/// The end that sends quotes.
#[expect(missing_debug_implementations, reason = "a world's socket has none")]
pub struct Sender<W: World = Host> {
    world: W,
    socket: Socket<W>,
    to: SocketAddr,
    next: u32,
}

impl<W: World> Sender<W> {
    /// Binds `from`, to send to `to`.
    ///
    /// # Errors
    ///
    /// Returns the kernel's refusal.
    pub fn new(world: &W, from: SocketAddr, to: SocketAddr) -> io::Result<Self> {
        let socket = world.net().udp_bind(from, &[])?;
        Ok(Self {
            world: world.clone(),
            socket,
            to,
            next: 0,
        })
    }
    /// Sends a price in cents, with the next number.
    ///
    /// # Errors
    ///
    /// Returns the kernel's refusal.
    pub fn send(&mut self, price: u32) -> io::Result<()> {
        let mut datagram = [0; 8];
        datagram[..4].copy_from_slice(&self.next.to_le_bytes());
        datagram[4..].copy_from_slice(&price.to_le_bytes());
        self.world.net().send_to(&self.socket, &datagram, self.to)?;
        self.next += 1;
        Ok(())
    }
}

/// What a receiver heard: the last price, and how many numbers it never saw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Heard {
    /// The price with the highest number.
    pub price: u32,
    /// How many quotes came.
    pub came: u32,
    /// How many lower numbers did not.
    pub missed: u32,
}

/// The end that hears quotes.
#[expect(missing_debug_implementations, reason = "a world's socket has none")]
pub struct Receiver<W: World = Host> {
    world: W,
    socket: Socket<W>,
}

impl<W: World> Receiver<W> {
    /// Binds `at`.
    ///
    /// # Errors
    ///
    /// Returns the kernel's refusal.
    pub fn new(world: &W, at: SocketAddr) -> io::Result<Self> {
        let socket = world.net().udp_bind(at, &[])?;
        Ok(Self { world: world.clone(), socket })
    }
    /// Listens for `time`, and says what was heard.
    ///
    /// # Errors
    ///
    /// Returns the kernel's refusal.
    pub fn listen_for(&self, time: Duration) -> io::Result<Heard> {
        let until = self.world.clock().now() + time;
        let (mut heard, mut highest) = (Heard::default(), None);
        loop {
            let mut datagram = [0; 8];
            if self.world.net().recv(&self.socket, &mut datagram)?.is_some() {
                let [number, price] = [0, 4].map(|at| u32::from_le_bytes([datagram[at], datagram[at + 1], datagram[at + 2], datagram[at + 3]]));
                heard.came += 1;
                if highest.is_none_or(|h| number > h) {
                    (highest, heard.price) = (Some(number), price);
                }
            } else if self.world.clock().now() >= until {
                heard.missed = highest.map_or(0, |h| h + 1 - heard.came);
                return Ok(heard);
            } else {
                self.world.net().poll_by(&self.socket, Interest::READABLE, until)?;
            }
        }
    }
}
