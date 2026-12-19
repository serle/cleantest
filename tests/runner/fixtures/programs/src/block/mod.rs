//! A memory block typestate, `Block<K, S, A>`: it has the public shape of a shared-memory
//! library's block and the shapes of its impl blocks.
//!
//! Bytes of kind `K` at stage `S`, held by `A`. Each impl block keeps its real bounds: blocks per
//! stage, `where K::Visibility: CpuVisible` blocks, method-level `where K: Nameable`,
//! `impl<K: NoRegistrations>` and `impl<K: HostKind>` blocks, blocks written by macros
//! (`refresh!`, `address_accessor!`, `safe_quiesce!`, `unsafe_quiesce!`), a concrete kind's own
//! block (`impl Block<Device, Reachable>`), and blocks generic in every argument. Each block that
//! marks a `#[verb]` says `#[sut(state)]`, and a block with none takes no attribute; a second
//! marked block of one self type says `part = n`. The bodies only count and plant faults.

mod attach;
mod kinds;
mod lend;
mod quiesce;
mod stages;

use core::{
    fmt::{self, Debug, Formatter},
    marker::PhantomData,
};

use cleantest_contract::{Bytes, GiveBack, Report, Sink, sut};
use serde::Deserialize;
use thiserror::Error;

#[cfg(feature = "device")]
pub use self::kinds::Device;
pub use self::kinds::{
    Anon, ByFd, Cpu0, CpuVisible, DeviceOnly, HostKind, Hugetlb, Kind, Live, Mapped, Memfd, Nameable, NoRegistrations, Owner, Placed, Populated, Primed, Quiesced, Reachable, Reaches, Reader,
    Reserved, Sharer,
};

/// `EINVAL`: an argument the kernel refuses.
const EINVAL: i32 = 22;
/// `ENOMEM`: the kernel could not find the memory.
const ENOMEM: i32 = 12;
/// `ENOENT`: no such file or directory.
const ENOENT: i32 = 2;

/// A stage a plan may plant a refusal at, once.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Report)]
pub enum Stage {
    /// `place`.
    Place,
    /// `populate`.
    Populate,
    /// `reach`.
    Reach,
    /// `prime_zeroed`.
    Prime,
}

/// Why a stage was refused.
#[derive(Clone, Debug, PartialEq, Eq, Error, Report)]
#[non_exhaustive]
pub enum AllocError {
    /// The hugetlb pool cannot back the block.
    #[error("the hugetlb pool cannot back {need} pages")]
    HugePagesUnavailable {
        /// Pages needed.
        need: usize,
    },
    /// A system call failed.
    #[error("`{call}` failed with errno {errno}")]
    Os {
        /// Which.
        call: &'static str,
        /// Its errno.
        errno: i32,
    },
    /// The length is not a whole number of the kind's pages.
    #[error("{len} bytes is not a whole number of {page}-byte pages")]
    Misaligned {
        /// The length asked for.
        len: usize,
        /// The kind's page.
        page: usize,
    },
    /// A range asked of the block ends before it starts, or past the block's end.
    #[error("the range {start}..{end} is not inside the block's {len} bytes")]
    OutOfRange {
        /// Where the range starts.
        start: usize,
        /// Where the range ends.
        end: usize,
        /// The block's length.
        len: usize,
    },
}

/// What a block will be: `sut:` in a scenario.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields, bound = "")]
pub struct Plan<K> {
    /// Bytes.
    pub len: usize,
    /// A refusal to plant, once.
    #[serde(default)]
    pub fail_at: Option<Stage>,
    /// Names already linked in the kind's directory.
    #[serde(default)]
    pub taken: Vec<String>,
    #[serde(skip)]
    _k: PhantomData<K>,
}
impl<K> Plan<K> {
    /// Creates a plan of `len` bytes.
    #[must_use]
    pub fn new(len: usize) -> Self {
        Self {
            len,
            fail_at: None,
            taken: vec![],
            _k: PhantomData,
        }
    }
}

/// The first eight bytes, as `Bytes` reports them.
#[derive(Clone, Debug, Default)]
pub struct Head(pub Vec<u8>);
impl Report for Head {
    fn report(&self, out: Sink<'_>) {
        Bytes(&self.0[..self.0.len().min(8)]).report(out);
    }
}

/// Bytes of kind `K` at stage `S`, held by `A`. A scenario scripts the kinds it lists, each
/// at its concrete type, so every block below is found for each, `where` bounds included.
#[sut(
    states(S = [Reserved, Placed, Populated, Reachable, Primed, Live, Quiesced, Mapped], A = [Owner, Sharer, Reader]),
    kinds(K = [Anon, Hugetlb, Memfd, #[cfg(feature = "device")] Device]),
)]
#[derive(Debug, Report)]
pub struct Block<K: Kind, S, A = Owner> {
    kind: K,
    len: usize,
    name: Option<String>,
    head: Head,
    #[report(skip)]
    fail_at: Option<Stage>,
    #[report(skip)]
    taken: Vec<String>,
    _s: PhantomData<fn() -> (S, A)>,
}

/// A stage that failed, holding the block at the stage it had reached.
#[derive(Error)]
#[error("the stage was refused: {error}")]
pub struct StageError<K: Kind, S, A = Owner> {
    block: Block<K, S, A>,
    error: AllocError,
}
impl<K: Kind, S, A> Debug for StageError<K, S, A> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("StageError").field("error", &self.error).finish_non_exhaustive()
    }
}
impl<K: Kind, S, A> StageError<K, S, A> {
    /// Returns the block and the refusal, so the caller can retry or release it.
    pub fn into_parts(self) -> (Block<K, S, A>, AllocError) {
        (self.block, self.error)
    }
}
/// A failed stage hands its block back: a scenario's next step retries or releases it.
impl<K: Kind, S, A> GiveBack for StageError<K, S, A> {
    type Value = Block<K, S, A>;
    type Refusal = AllocError;
    fn give_back(self) -> (Option<Block<K, S, A>>, AllocError) {
        (Some(self.block), self.error)
    }
}

/// A name that could not be given.
#[derive(Error)]
pub enum LinkError<K: Kind> {
    /// The name is taken; the block comes back, unnamed.
    #[error("the name is taken")]
    Exists {
        /// The block, still primed.
        block: Block<K, Primed>,
    },
    /// The link failed; the block is released.
    #[error("the link failed: {0}")]
    Alloc(AllocError),
}
impl<K: Kind> Debug for LinkError<K> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exists { .. } => f.debug_struct("Exists").finish_non_exhaustive(),
            Self::Alloc(e) => f.debug_tuple("Alloc").field(e).finish(),
        }
    }
}
/// What a refused link reports.
#[derive(Debug, Error, Report)]
#[non_exhaustive]
pub enum LinkRefused {
    /// The name is taken.
    #[error("the name is taken")]
    Exists,
    /// The link failed.
    #[error("the link failed: {0}")]
    Alloc(AllocError),
}
/// `Exists` hands the block back; `Alloc` does not.
impl<K: Kind> GiveBack for LinkError<K> {
    type Value = Block<K, Primed>;
    type Refusal = LinkRefused;
    fn give_back(self) -> (Option<Block<K, Primed>>, LinkRefused) {
        match self {
            Self::Exists { block } => (Some(block), LinkRefused::Exists),
            Self::Alloc(e) => (None, LinkRefused::Alloc(e)),
        }
    }
}

/// What a release did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Report)]
pub struct ReleaseReport {
    /// The bytes were zeroed.
    pub zeroed: bool,
    /// The block's length.
    pub len: usize,
}

/// Why a prime hook refused the bytes it was given.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
#[error("the prime hook refused the bytes: {reason}")]
pub struct HookError {
    /// What the hook found wrong.
    pub reason: &'static str,
}

/// What `lend` returns: the block, out of the owner's hands until it comes back.
pub struct Lent<T>(T);
impl<T> Debug for Lent<T> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.debug_struct("Lent").finish_non_exhaustive()
    }
}
impl<T> Lent<T> {
    /// Returns the lent value.
    pub fn into_inner(self) -> T {
        self.0
    }
}

/// The bytes a CPU sees.
#[derive(Debug)]
pub struct HostView<'a>(&'a [u8]);
impl HostView<'_> {
    /// Returns the number of bytes.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }
    /// Returns `true` when there are no bytes.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A file's identity: device and inode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Report)]
pub struct FileId {
    /// The device.
    pub dev: u64,
    /// The inode.
    pub ino: u64,
}

/// What `unlink_if_current` did.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Report)]
pub enum Unlinked {
    /// The name was this block's, and is gone.
    Removed,
    /// The name is another block's now, or none.
    NotOurs,
}

/// A target a block's address is asked for.
#[derive(Clone, Copy, Debug)]
pub struct Cpu;

/// A hand-driven prime that failed.
#[derive(Error)]
pub enum PrimeError<K: Kind> {
    /// The hook failed; the block is back at `Reachable`.
    #[error("the prime failed: {error}")]
    Hook {
        /// The block.
        block: Block<K, Reachable>,
        /// The hook's error.
        error: HookError,
    },
}

impl<K: Kind> Debug for PrimeError<K> {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::Hook { error, .. } => f.debug_struct("Hook").field("error", error).finish_non_exhaustive(),
        }
    }
}

impl<K: Kind, S, A> Block<K, S, A> {
    fn into_state<T, B>(self) -> Block<K, T, B> {
        Block {
            kind: self.kind,
            len: self.len,
            name: self.name,
            head: self.head,
            fail_at: self.fail_at,
            taken: self.taken,
            _s: PhantomData,
        }
    }
    fn fault(&mut self, at: Stage) -> Option<AllocError> {
        if self.fail_at != Some(at) {
            return None;
        }
        self.fail_at = None;
        Some(match at {
            Stage::Populate if K::PAGE > 4096 => AllocError::HugePagesUnavailable { need: self.len / K::PAGE },
            Stage::Place => AllocError::Os { call: "mbind", errno: EINVAL },
            Stage::Populate | Stage::Prime => AllocError::Os { call: "madvise", errno: ENOMEM },
            Stage::Reach => AllocError::Os { call: "ibv_reg_mr", errno: ENOMEM },
        })
    }
    fn advance<T>(mut self, at: Stage) -> Result<Block<K, T>, StageError<K, S, A>> {
        match self.fault(at) {
            Some(error) => Err(StageError { block: self, error }),
            None => Ok(self.into_state()),
        }
    }
}
