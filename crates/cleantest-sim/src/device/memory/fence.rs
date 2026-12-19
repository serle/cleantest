//! What a card's work signals once, shown to the program as a sync file: a descriptor that polls
//! as readable from then on.
//!
//! ```text
//!  e.memories().new_sync_file("frame")  ──▶ (Fence, descriptor)
//!  the card:     fence.signal()              the program:  poll(descriptor)
//!  another one:  e.memories().sync_file(fd)  ──▶ Fence ──▶ out.when(fence.watch(), work)
//! ```

use core::fmt;
use std::{
    io,
    os::fd::{BorrowedFd, OwnedFd},
    sync::Arc,
};

use super::DeviceMemories;
use crate::{
    device::{Want, Watch, watch::Word},
    os::FenceObject,
};

/// A fence: not signalled until a card signals it, and signalled for good after.
///
/// `Clone`: every clone is the same fence, and dropping one signals nothing.
///
/// ```no_run
/// # fn f(e: &cleantest_sim::provider::Provider<'_>) -> std::io::Result<()> {
/// let (done, fd) = e.memories().new_sync_file("frame")?;
/// // .. and from the card, when the frame is drawn:
/// done.signal();
/// # drop(fd); Ok(()) }
/// ```
#[derive(Clone)]
pub struct Fence(Arc<FenceObject>);

impl fmt::Debug for Fence {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Fence").field("signalled", &self.is_signalled()).finish()
    }
}

impl Fence {
    /// Signals it: its sync files read as ready from now on. A second signal does nothing.
    pub fn signal(&self) {
        self.0.signal();
    }
    /// Returns whether it has signalled.
    #[must_use]
    pub fn is_signalled(&self) -> bool {
        self.0.is_signalled()
    }
    /// Returns a watch on the instant it signals, for [`Outbox::when`](crate::device::Outbox::when).
    #[must_use]
    pub fn watch(&self) -> Watch {
        Watch::over(Word::Fence(self.clone()), Want::Equal(1))
    }
}

impl DeviceMemories<'_> {
    /// Makes a fence and a sync file of it, whose name is `name`. The descriptor is the
    /// program's to close, and the fence outlives it.
    ///
    /// # Errors
    ///
    /// The host's refusal of the descriptor.
    pub fn new_sync_file(&self, name: &str) -> io::Result<(Fence, OwnedFd)> {
        let fence = FenceObject::pending();
        let fd = self.os.kernel().new_sync_file(name, [Arc::clone(&fence)].into())?;
        Ok((Fence(fence), fd))
    }

    /// Returns the fence of the sync file `fd`, which signals once all of the file's have:
    /// `None` for any other descriptor.
    #[must_use]
    pub fn sync_file(&self, fd: BorrowedFd<'_>) -> Option<Fence> {
        self.os.kernel().fence_of(fd).map(Fence)
    }
}
