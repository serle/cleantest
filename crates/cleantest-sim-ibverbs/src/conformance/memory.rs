//! The registered memory of one side of a case ([`Memory`]), and what a request lends of it
//! ([`Lent`]).

use core::ptr::{self, NonNull};

use cleantest_conformance::Stop;
use devlib_ibverbs::abi::{self, ibv_access_flags};
use devlib_ibverbs::{CardBuffer, Mr, MrSpec, Pd, Range, Windowed};
use worldports::{Booked, World};

use crate::conformance::tables::Library;

/// How much memory each side registers.
pub(crate) const BYTES: usize = 65_536;

/// One side's memory, registered: read and written by copies only, since the card writes it.
pub(crate) struct Memory<W: World> {
    /// Deregistered, by its drop, before the memory is freed.
    pub(crate) mr: Mr<W>,
    at: NonNull<u8>,
    _bytes: Box<[u64]>,
}

impl<W: World> Memory<W> {
    /// Registers zeroed memory in `pd` with `access`.
    pub(crate) fn register(verbs: &Library<W>, pd: &Pd<W>, access: ibv_access_flags) -> Result<Self, Stop> {
        let mut bytes = vec![0_u64; BYTES / 8].into_boxed_slice();
        let at = NonNull::from(&mut *bytes).cast::<u8>();
        let spec = MrSpec {
            pd,
            range: Range::Host { addr: at, len: BYTES },
            access,
            iova: None,
        };
        // SAFETY: the memory is this value's, freed only after the registration: fields drop in
        // order, and a box's bytes do not move with it.
        let mr = unsafe { Mr::register(verbs, spec) }.map_err(|e| Stop::Failed(format!("{BYTES} bytes register: {e}: {}", e.error())))?;
        Ok(Self { mr, at, _bytes: bytes })
    }

    /// Lets the registration go, and keeps the bytes: what the library answered, and whether the
    /// bytes at `from` are still `bytes` can be asked of what is left.
    pub(crate) fn deregister(self) -> Result<Plain, std::io::Error> {
        let Self { mr, at, _bytes: bytes } = self;
        match mr.deregister() {
            Ok(()) => Ok(Plain { at, _bytes: bytes }),
            // The memory goes only after its registration.
            Err(e) => {
                let (mr, error) = e.into_parts();
                drop(mr);
                // It may be registered still, so it is never freed.
                core::mem::forget(bytes);
                Err(error)
            }
        }
    }

    /// `len` bytes from `from`, lent to a request.
    pub(crate) fn lend(&self, from: usize, len: usize) -> Lent {
        assert!(from + len <= BYTES, "inside the memory");
        Lent {
            addr: self.mr.iova() + from as u64,
            len: u32::try_from(len).expect("at most 64 KiB"),
            lkey: self.mr.lkey(),
            mr: self.mr.as_ptr(),
            pd: self.mr.pd().as_non_null().as_ptr(),
        }
    }

    /// Writes `bytes` at `to`.
    pub(crate) fn write(&self, to: usize, bytes: &[u8]) {
        assert!(to + bytes.len() <= BYTES, "inside the memory");
        let to = self.at.as_ptr().wrapping_add(to);
        // SAFETY: the range is this value's memory, and no request that writes it is out: each
        // case writes before it posts.
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), to, bytes.len()) };
    }

    /// The `len` bytes at `from`.
    pub(crate) fn read(&self, from: usize, len: usize) -> Vec<u8> {
        read(self.at, from, len)
    }
}

/// Memory whose registration was let go.
pub(crate) struct Plain {
    at: NonNull<u8>,
    _bytes: Box<[u64]>,
}

impl Plain {
    /// The `len` bytes at `from`.
    pub(crate) fn read(&self, from: usize, len: usize) -> Vec<u8> {
        read(self.at, from, len)
    }
}

/// The `len` bytes at `from` of the [`BYTES`] at `at`, which the card may have written.
fn read(at: NonNull<u8>, from: usize, len: usize) -> Vec<u8> {
    assert!(from + len <= BYTES, "inside the memory");
    let mut bytes = vec![0; len];
    let from = at.as_ptr().wrapping_add(from);
    // SAFETY: the range is the caller's live memory, and each case reads it after the completion
    // of what wrote it.
    unsafe { ptr::copy_nonoverlapping(from, bytes.as_mut_ptr(), len) };
    bytes
}

/// A range of a [`Memory`], or nothing, as a request lends it.
///
/// It holds no count of the registration: each case drops its memory only after its pairs.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Lent {
    pub(crate) addr: u64,
    pub(crate) len: u32,
    lkey: u32,
    mr: *mut abi::ibv_mr,
    pd: *mut abi::ibv_pd,
}

impl Lent {
    /// What a request with no memory lends.
    pub(crate) const NOTHING: Self = Self {
        addr: 0,
        len: 0,
        lkey: 0,
        mr: ptr::null_mut(),
        pd: ptr::null_mut(),
    };
}

// SAFETY: a range stays registered until the pairs of its case are destroyed, and nothing else
// is lent over it while a request has it: each case uses ranges apart.
unsafe impl Booked for Lent {
    fn mark_posted(&mut self) {}
    fn unpost(&mut self) {}
}

// SAFETY: the range is inside the registration, whose memory does not move with this value.
unsafe impl CardBuffer for Lent {
    fn sge(&self) -> abi::ibv_sge {
        abi::ibv_sge {
            addr: self.addr,
            length: self.len,
            lkey: self.lkey,
        }
    }

    fn pd(&self) -> *mut abi::ibv_pd {
        self.pd
    }
}

// SAFETY: as above; the case registers with `MW_BIND` the memory it binds.
unsafe impl Windowed for Lent {
    fn bind_info(&self) -> abi::ibv_mw_bind_info {
        abi::ibv_mw_bind_info {
            mr: self.mr,
            addr: self.addr,
            length: u64::from(self.len),
            mw_access_flags: ibv_access_flags::REMOTE_WRITE.bits(),
        }
    }

    fn pd(&self) -> *mut abi::ibv_pd {
        self.pd
    }
}
