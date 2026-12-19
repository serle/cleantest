//! Attaching a published block from another process: mapped, read-only or shared.

use core::{ptr, sync::atomic::AtomicU64};

use cleantest_contract::{sut, verb};

use super::{AllocError, Block, ByFd, CpuVisible, FileId, HostView, Kind, Mapped, Nameable, Plan, Reader, Reserved, Sharer, Unlinked};

impl<K: Kind, A> Block<K, Mapped, A> {
    /// Attaches another process's block named `name` (a constructor: no `self`, not a verb).
    ///
    /// # Errors
    ///
    /// [`AllocError::Os`] when the name is absent.
    pub fn attach(name: &str, len: usize) -> Result<Self, AllocError> {
        let mut b = Block::<K, Reserved>::reserve(&Plan::new(len))?.into_state::<Mapped, A>();
        b.name = Some(name.to_owned());
        Ok(b)
    }
}

impl<K: Kind> Block<K, Mapped, Reader> {
    /// Registers a reader's mapping with `targets`: generic over them, so not a verb.
    pub fn reach<R: Into<String>>(self, targets: R) -> (Self, String) {
        (self, targets.into())
    }
}

#[sut(state, part = 2)]
impl<K: Kind, S, A> Block<K, S, A> {
    /// Removes the block's name if it is still this block's.
    ///
    /// # Errors
    ///
    /// [`AllocError::Os`] when the unlink fails.
    #[verb]
    pub fn unlink_if_current(&self) -> Result<Unlinked, AllocError>
    where
        K: Nameable,
    {
        Ok(if self.name.is_some() { Unlinked::Removed } else { Unlinked::NotOurs })
    }
}

#[sut(state, part = 3)]
impl<K: Kind, S, A> Block<K, S, A> {
    /// Returns the block's file identity.
    ///
    /// # Panics
    ///
    /// Never: a block's length fits in `u64`.
    #[must_use]
    #[verb]
    pub fn file_id(&self) -> FileId
    where
        K: ByFd,
    {
        FileId {
            dev: 0x2a,
            ino: u64::try_from(self.len).expect("invariant: a block's length fits in u64"),
        }
    }
}

impl<K: Kind> Block<K, Mapped, Sharer> {
    /// Returns the bytes as atomics.
    #[must_use]
    pub fn atomics(&self) -> &[AtomicU64] {
        &[]
    }
}

impl<K: Kind> Block<K, Mapped, Sharer>
where
    K::Visibility: CpuVisible,
{
    /// Returns a raw pointer to the bytes.
    #[must_use]
    pub const fn as_mut_ptr(&self) -> *mut u8 {
        ptr::null_mut()
    }
}

impl<K: Kind, A> Block<K, Mapped, A>
where
    K::Visibility: CpuVisible,
{
    /// Returns the bytes a CPU sees.
    #[must_use]
    pub fn view(&self) -> HostView<'_> {
        HostView(&self.head.0)
    }
}

#[sut(state, part = 3)]
impl<K: Kind, A> Block<K, Mapped, A> {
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
