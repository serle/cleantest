//! Lending a primed block out of its owner's hands, and publishing it.

use core::{ptr, sync::atomic::AtomicU64};

use cleantest_contract::{sut, verb};

use super::{Block, ByFd, CpuVisible, HostView, Kind, Lent, Live, Primed};

impl<K: Kind> Block<K, Primed> {
    /// Lends the block out: it comes back through `Lent::into_inner`.
    pub fn lend(self) -> Lent<Self> {
        Lent(self)
    }
}

#[sut(state)]
impl<K: Kind> Block<K, Live> {
    /// Returns the block's name, if it was linked.
    #[must_use]
    #[verb]
    pub fn name(&self) -> Option<String> {
        self.name.clone()
    }
}

impl<K: Kind> Block<K, Live>
where
    K::Visibility: CpuVisible,
{
    /// Returns a raw pointer to the bytes.
    #[must_use]
    pub const fn as_mut_ptr(&self) -> *mut u8 {
        ptr::null_mut()
    }
    /// Returns the bytes as atomics, for a writer that shares them.
    #[must_use]
    pub fn atomics(&self) -> &[AtomicU64] {
        &[]
    }
}

impl<K: Kind> Block<K, Live>
where
    K::Visibility: CpuVisible,
{
    /// Returns the bytes a CPU sees.
    #[must_use]
    pub fn view(&self) -> HostView<'_> {
        HostView(&self.head.0)
    }
}

#[sut(state, part = 2)]
impl<K: Kind> Block<K, Live> {
    /// Returns the descriptor another process maps the block by.
    #[must_use]
    #[verb]
    pub fn share_fd(&self) -> i32
    where
        K: ByFd,
    {
        3
    }
}
