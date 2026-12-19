//! The impl-writing macros: `refresh!`, `address_accessor!`, `safe_quiesce!` and
//! `unsafe_quiesce!`, each writing a block per stage.

use core::ptr;

use super::*;

// ---- block.rs's macros.

/// `refresh` on `Primed`, `Live` and `Mapped`.
macro_rules! refresh {
    ($($stage:ty),*) => {$(
        #[sut(state)]
        impl<K: Kind, A> Block<K, $stage, A> {
            /// Re-populates without changing content.
            ///
            /// # Errors
            ///
            /// Never, in the stand-in.
            #[verb]
            pub fn refresh(&self) -> Result<(), AllocError> {
                Ok(())
            }
        }
    )*};
}
refresh!(Primed, Live, Mapped);

/// `address` on `Live` and `Mapped`: generic over
/// the target, so not a verb.
macro_rules! address_accessor {
    ($($stage:ty),*) => {$(
        impl<K: Kind, A> Block<K, $stage, A> {
            /// The address target `T` reaches `range` at.
            ///
            /// # Errors
            ///
            /// `Misaligned` past the end.
            pub fn address<T>(&self, range: core::ops::Range<usize>) -> Result<<K as Reaches<T>>::Address, AllocError>
            where
                K: Reaches<T, Address = u64>,
            {
                if range.start > range.end || range.end > self.len {
                    return Err(AllocError::Misaligned { len: range.end, page: self.len });
                }
                Ok(0x7f00_0000_0000 + range.start as u64)
            }
        }
    )*};
}
address_accessor!(Live, Mapped);

/// The safe `quiesce` of a kind no device reaches.
macro_rules! safe_quiesce {
    ($($stage:ty),*) => {$(
        #[sut(state, part = 4)]
        impl<K: NoRegistrations> Block<K, $stage> {
            /// Declares the block unused: safe, because no device holds its address.
            #[must_use]
            #[verb]
            pub fn quiesce(self) -> Block<K, Quiesced> {
                self.to()
            }
        }
    )*};
}
safe_quiesce!(Primed, Live);

#[sut(state, part = 2)]
impl<K: NoRegistrations, A> Block<K, Mapped, A> {
    /// Declares the mapping unused: safe, because no device holds its address.
    #[must_use]
    #[verb]
    pub fn quiesce(self) -> Block<K, Quiesced, A> {
        self.to()
    }
}

/// The `unsafe` `quiesce` of a kind a device reaches: a script
/// cannot give its proof, so it is not a verb.
#[cfg_attr(not(feature = "device"), allow(unused_macros, reason = "its one kind is gated"))]
macro_rules! unsafe_quiesce {
    ($t:ty) => {
        unsafe_quiesce!(@one $t; Primed);
        unsafe_quiesce!(@one $t; Live);
        impl<Acc> Block<$t, Mapped, Acc> {
            /// Declares the mapping unused by every device.
            ///
            /// # Safety
            ///
            /// Every queue that holds this block's address has been drained.
            #[must_use]
            pub unsafe fn quiesce(self) -> Block<$t, Quiesced, Acc> {
                self.to()
            }
        }
    };
    (@one $t:ty; $stage:ty) => {
        impl Block<$t, $stage> {
            /// Declares the block unused by every device.
            ///
            /// # Safety
            ///
            /// Every queue that holds this block's address has been drained.
            #[must_use]
            pub unsafe fn quiesce(self) -> Block<$t, Quiesced> {
                self.to()
            }
        }
    };
}
#[cfg(feature = "device")]
unsafe_quiesce!(Device);

#[sut(state)]
impl<K: Kind, A> Block<K, Quiesced, A> {
    /// Unmaps; the block is gone, and the report is what it did.
    ///
    /// # Errors
    ///
    /// `Os` when the unmap fails.
    #[verb]
    pub fn release(self) -> Result<ReleaseReport, AllocError> {
        Ok(ReleaseReport { zeroed: false, len: self.len })
    }
}

#[sut(state, part = 2)]
impl<K: Kind, A> Block<K, Quiesced, A> {
    /// Releases the bytes into a pool the host keeps.
    ///
    /// # Errors
    ///
    /// As `release`.
    #[verb]
    pub fn release_into(self, pool: &str) -> Result<ReleaseReport, AllocError>
    where
        K: HostKind,
    {
        let _ = pool;
        Ok(ReleaseReport { zeroed: true, len: self.len })
    }
}

impl<K: HostKind> Block<K, Primed> {
    /// The one-call door for a plain need, zero-primed (a constructor: not a verb).
    ///
    /// # Errors
    ///
    /// As `reserve`.
    pub fn stage_zeroed(len: usize) -> Result<Self, AllocError> {
        let b = Block::<K, Reserved>::reserve(&Plan::new(len))?;
        Ok(b.to())
    }
}

impl<K: HostKind> Block<K, Primed>
where
    K::Visibility: CpuVisible,
{
    /// The one-call door with the caller's hook (a constructor: not a verb).
    ///
    /// # Errors
    ///
    /// As `reserve`.
    pub fn stage(len: usize, hook: impl FnOnce(&mut [u8])) -> Result<Self, AllocError> {
        let mut b = Self::stage_zeroed(len)?;
        hook(&mut b.head.0);
        Ok(b)
    }
}

// ---- block/attach.rs.

impl<K: Kind, A> Block<K, Mapped, A> {
    /// Attaches another process's block named `name` (a constructor: no `self`, not a verb).
    ///
    /// # Errors
    ///
    /// `Os` when the name is absent.
    pub fn attach(name: &str, len: usize) -> Result<Self, AllocError> {
        let mut b = Block::<K, Reserved>::reserve(&Plan::new(len))?.to::<Mapped, A>();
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
    /// `Os` when the unlink fails.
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
    /// The block's file identity.
    #[must_use]
    #[verb]
    pub fn file_id(&self) -> FileId
    where
        K: ByFd,
    {
        FileId { dev: 0x2a, ino: self.len as u64 }
    }
}

impl<K: Kind> Block<K, Mapped, Sharer> {
    /// The bytes as atomics.
    #[must_use]
    pub fn atomics(&self) -> &[AtomicU64] {
        &[]
    }
}

impl<K: Kind> Block<K, Mapped, Sharer>
where
    K::Visibility: CpuVisible,
{
    /// A raw pointer to the bytes.
    #[must_use]
    pub const fn as_mut_ptr(&self) -> *mut u8 {
        ptr::null_mut()
    }
}

impl<K: Kind, A> Block<K, Mapped, A>
where
    K::Visibility: CpuVisible,
{
    /// The bytes a CPU sees.
    #[must_use]
    pub fn view(&self) -> HostView<'_> {
        HostView(&self.head.0)
    }
}

#[sut(state, part = 3)]
impl<K: Kind, A> Block<K, Mapped, A> {
    /// The descriptor another process maps the block by.
    #[must_use]
    #[verb]
    pub fn share_fd(&self) -> i32
    where
        K: ByFd,
    {
        3
    }
}
