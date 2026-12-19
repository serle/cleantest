//! The blocks the stage macros write: refreshing, address accessors, and quiescing, safe or not
//! by kind.

use core::ops::Range;

use cleantest_contract::{sut, verb};

#[cfg(feature = "device")]
use super::Device;
use super::{AllocError, Block, CpuVisible, HostKind, Kind, Live, Mapped, NoRegistrations, Plan, Primed, Quiesced, Reaches, ReleaseReport, Reserved};

/// Writes `refresh` on `Primed`, `Live` and `Mapped`.
macro_rules! refresh {
    ($($stage:ty),*) => {$(
        #[sut(state)]
        impl<K: Kind, A> Block<K, $stage, A> {
            /// Repopulates the block without changing its content.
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

/// Writes `address` on `Live` and `Mapped`: generic over the target, so not a verb.
macro_rules! address_accessor {
    ($($stage:ty),*) => {$(
        impl<K: Kind, A> Block<K, $stage, A> {
            /// Returns the address target `T` reaches `range` at.
            ///
            /// # Errors
            ///
            /// [`AllocError::OutOfRange`] for a range that ends before it starts or past the
            /// block's end.
            pub fn address<T>(&self, range: Range<usize>) -> Result<<K as Reaches<T>>::Address, AllocError>
            where
                K: Reaches<T, Address = u64>,
            {
                if range.start > range.end || range.end > self.len {
                    return Err(AllocError::OutOfRange { start: range.start, end: range.end, len: self.len });
                }
                let start = u64::try_from(range.start).expect("invariant: a block's length fits in u64");
                Ok(0x7f00_0000_0000 + start)
            }
        }
    )*};
}
address_accessor!(Live, Mapped);

/// Writes the safe `quiesce` of a kind no device reaches.
macro_rules! safe_quiesce {
    ($($stage:ty),*) => {$(
        #[sut(state, part = 4)]
        impl<K: NoRegistrations> Block<K, $stage> {
            /// Declares the block unused: safe, because no device holds its address.
            #[must_use]
            #[verb]
            pub fn quiesce(self) -> Block<K, Quiesced> {
                self.into_state()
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
        self.into_state()
    }
}

/// Writes the `unsafe` `quiesce` of a kind a device reaches: a script cannot give its proof, so
/// it is not a verb.
#[cfg_attr(not(feature = "device"), expect(unused_macros, reason = "its one kind is gated"))]
macro_rules! unsafe_quiesce {
    ($t:ty) => {
        unsafe_quiesce!(@one $t; Primed);
        unsafe_quiesce!(@one $t; Live);
        impl<Acc> Block<$t, Mapped, Acc> {
            /// Declares the mapping unused by every device.
            ///
            /// # Safety
            /// Every queue that holds this block's address has been drained.
            #[must_use]
            pub unsafe fn quiesce(self) -> Block<$t, Quiesced, Acc> {
                self.into_state()
            }
        }
    };
    (@one $t:ty; $stage:ty) => {
        impl Block<$t, $stage> {
            /// Declares the block unused by every device.
            ///
            /// # Safety
            /// Every queue that holds this block's address has been drained.
            #[must_use]
            pub unsafe fn quiesce(self) -> Block<$t, Quiesced> {
                self.into_state()
            }
        }
    };
}
#[cfg(feature = "device")]
unsafe_quiesce!(Device);

#[sut(state)]
impl<K: Kind, A> Block<K, Quiesced, A> {
    /// Unmaps the block and returns the report of what it did; the block is gone.
    ///
    /// # Errors
    ///
    /// [`AllocError::Os`] when the unmap fails.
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
    /// As [`Block::release`].
    #[verb]
    pub fn release_into(self, _pool: &str) -> Result<ReleaseReport, AllocError>
    where
        K: HostKind,
    {
        Ok(ReleaseReport { zeroed: true, len: self.len })
    }
}

impl<K: HostKind> Block<K, Primed> {
    /// Builds a zero-primed block for a plain need in one call (a constructor, not a verb).
    ///
    /// # Errors
    ///
    /// As [`Block::reserve`].
    pub fn stage_zeroed(len: usize) -> Result<Self, AllocError> {
        let b = Block::<K, Reserved>::reserve(&Plan::new(len))?;
        Ok(b.into_state())
    }
}

impl<K: HostKind> Block<K, Primed>
where
    K::Visibility: CpuVisible,
{
    /// Builds a primed block in one call, its bytes filled by the caller's hook (a constructor, not a verb).
    ///
    /// # Errors
    ///
    /// As [`Block::reserve`].
    pub fn stage(len: usize, hook: impl FnOnce(&mut [u8])) -> Result<Self, AllocError> {
        let mut b = Self::stage_zeroed(len)?;
        hook(&mut b.head.0);
        Ok(b)
    }
}
