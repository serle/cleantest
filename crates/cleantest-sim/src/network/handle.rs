//! `w.network()`: the test's handle on the world's network, for what another program or the
//! administrator does to it.

use std::{io, os::fd::AsFd};

use super::{SimXdpRx, errno};
use crate::{SimKernel, SimWorld};

/// The test's handle on its world's network.
#[derive(Debug)]
pub struct SimNetwork<'w> {
    kernel: &'w SimKernel,
}

impl SimWorld {
    /// Returns the world's network: `w.network().steer(&rx)`.
    #[must_use]
    pub fn network(&self) -> SimNetwork<'_> {
        SimNetwork::new(self.kernel())
    }
}

impl<'w> SimNetwork<'w> {
    pub(crate) const fn new(kernel: &'w SimKernel) -> Self {
        Self { kernel }
    }
    pub(super) const fn kernel(&self) -> &'w SimKernel {
        self.kernel
    }
    /// Steers the frames that arrive on the queue `rx` is bound to, to `rx`, until its socket is
    /// released: what an XDP program attached to the interface does, with the socket in its map.
    /// Before it, the queue's frames go to the kernel's own stack, which this world has none of,
    /// and a zero-copy socket moves no frame at all.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a half of another world, `EBUSY` where a library's program has the port.
    pub fn steer(&self, rx: &SimXdpRx) -> io::Result<()> {
        let kernel = self.kernel;
        let socket = kernel.xsk_of(rx.as_fd()).ok_or_else(|| errno(libc::EINVAL))?;
        kernel.network().steer(socket)
    }

    /// Steers the flow of `s`, a TCP stream, or of each connection `s`, a listener, accepts from
    /// here, to `queue` of the interface `name`: what a flow rule on the card does. While a
    /// dma-buf is bound to the queue, the flow's bytes land in it.
    ///
    /// # Errors
    ///
    /// `ENODEV` for no such interface, `InvalidInput` for a queue past its count or a socket
    /// that is no TCP one.
    pub fn steer_flow(&self, s: &impl AsFd, name: &str, queue: u32) -> io::Result<()> {
        let kernel = self.kernel;
        let id = kernel.tcp_of(s.as_fd()).ok_or_else(|| errno(libc::EINVAL))?;
        kernel.network().tcp_steer(id, name, queue)
    }

    /// Brings the interface `name` up, or down: a kick on an interface that is down answers
    /// `ENETDOWN`, and a frame that reaches it is lost.
    ///
    /// # Errors
    ///
    /// `ENODEV` for no such interface.
    pub fn set_up(&self, name: &str, up: bool) -> io::Result<()> {
        self.kernel.network().set_up(name, up)
    }

    /// Closes the other descriptors of the `AF_XDP` sockets on `name` (`xsk: { extra_ref: true }`)
    /// and returns how many there were: a socket the program closed before is released from here.
    ///
    /// # Errors
    ///
    /// `ENODEV` for no such interface.
    pub fn release_extra_refs(&self, name: &str) -> io::Result<usize> {
        let kernel = self.kernel;
        let now = kernel.process().machine.clock.now_unobserved();
        kernel.network().release_extra_refs(name, now)
    }

    /// Ends the other program's socket on `queue` of `name` (`queue: { rebind_by_other: at_close }`)
    /// and returns whether there was one.
    ///
    /// # Errors
    ///
    /// `ENODEV` for no such interface, `InvalidInput` for a queue past its count.
    pub fn end_other_program(&self, name: &str, queue: u32) -> io::Result<bool> {
        self.kernel.network().end_other(name, queue)
    }
}
