//! The two halves of a simulated `AF_XDP` socket: `Host`'s own, over the world's kernel, whose
//! bursts first let the network run up to the world's now. A burst that finds nothing is a spin
//! point of a scheduled run, so a polling loop lets time move to the next frame.

use core::fmt;
use std::os::fd::{AsFd, BorrowedFd};

use worldports::{Leak, XdpDesc, XdpRx, XdpTag, XdpTx};
use worldports_host::{LibcXdpRx, LibcXdpTx};

use crate::{alloc_depth::WorldCall, os::SimKernel, sched::run};

/// Writes what both halves share.
macro_rules! half {
    ($name:ident, $inner:ident) => {
        impl $name {
            pub(crate) const fn new(inner: $inner<SimKernel>, kernel: SimKernel) -> Self {
                Self { inner, kernel }
            }
            pub(crate) const fn inner(&self) -> &$inner<SimKernel> {
                &self.inner
            }
            /// Lets the network run up to the world's now.
            fn settle(&self) {
                let _world = WorldCall::enter();
                drop(self.kernel.network());
                self.kernel.tell_network();
            }
        }
        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Debug::fmt(&self.inner, f)
            }
        }
        impl AsFd for $name {
            fn as_fd(&self) -> BorrowedFd<'_> {
                self.inner.as_fd()
            }
        }
        impl Leak for $name {
            #[track_caller]
            fn leak(self) {
                self.inner.leak();
            }
        }
    };
}

/// The receive half of a simulated `AF_XDP` socket: its rx and fill rings.
pub struct SimXdpRx {
    inner: LibcXdpRx<SimKernel>,
    kernel: SimKernel,
}

/// The transmit half of a simulated `AF_XDP` socket: its tx and completion rings.
pub struct SimXdpTx {
    inner: LibcXdpTx<SimKernel>,
    kernel: SimKernel,
}

half!(SimXdpRx, LibcXdpRx);
half!(SimXdpTx, LibcXdpTx);

/// A burst that takes: a look at what has arrived by now.
fn taking(call: &str, mut burst: impl FnMut() -> usize) -> usize {
    run::look(call, || Some(burst()).filter(|n| *n > 0)).unwrap_or(0)
}

// SAFETY: every answer is the inner half's, which keeps `XdpRx`'s promises over a kernel that
// follows the ring's protocol; the wrapper only runs the network first.
unsafe impl XdpRx for SimXdpRx {
    fn tag(&self) -> XdpTag {
        self.inner.tag()
    }
    fn chunk_size(&self) -> u32 {
        self.inner.chunk_size()
    }
    fn zero_copy(&self) -> bool {
        self.inner.zero_copy()
    }
    fn need_wakeup(&self) -> bool {
        self.inner.need_wakeup()
    }
    fn needs_kick(&self) -> bool {
        self.settle();
        self.inner.needs_kick()
    }
    unsafe fn fill_addrs(&mut self, addrs: &[u64]) -> usize {
        // What is due came before these chunks were given.
        self.settle();
        // SAFETY: the caller's contract (`XdpRx::fill_addrs`'s `# Safety`), passed on.
        unsafe { self.inner.fill_addrs(addrs) }
    }
    fn receive_descs(&mut self, descs: &mut [XdpDesc]) -> usize {
        taking("net.xdp_receive", || {
            self.settle();
            self.inner.receive_descs(descs)
        })
    }
}

// SAFETY: as the receive half's: every answer is the inner half's.
unsafe impl XdpTx for SimXdpTx {
    fn tag(&self) -> XdpTag {
        self.inner.tag()
    }
    fn chunk_size(&self) -> u32 {
        self.inner.chunk_size()
    }
    fn zero_copy(&self) -> bool {
        self.inner.zero_copy()
    }
    fn need_wakeup(&self) -> bool {
        self.inner.need_wakeup()
    }
    fn needs_kick(&self) -> bool {
        self.inner.needs_kick()
    }
    unsafe fn transmit_descs(&mut self, descs: &[XdpDesc]) -> usize {
        // SAFETY: the caller's contract (`XdpTx::transmit_descs`'s `# Safety`), passed on.
        unsafe { self.inner.transmit_descs(descs) }
    }
    fn complete_addrs(&mut self, addrs: &mut [u64]) -> usize {
        taking("net.xdp_complete", || {
            self.settle();
            self.inner.complete_addrs(addrs)
        })
    }
}
