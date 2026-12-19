//! A shared-memory library's `Block<K, S, A>` and its impl shapes: bytes of kind `K` at stage `S`,
//! held by `A`. Each impl block has its own bounds: blocks per stage, `where K::Visibility:
//! CpuVisible` blocks, method-level `where K: Nameable`, `impl<K: NoRegistrations>` and
//! `impl<K: HostKind>` blocks, the `refresh!`, `address_accessor!`, `safe_quiesce!` and
//! `unsafe_quiesce!` macros, a concrete kind's own block (`impl Block<Device, Reachable>`), and
//! blocks generic in every argument. Each block that marks a `#[verb]` says `#[sut(state)]`, and a
//! block with none takes no attribute; a second marked block of one self type says `part = n`. The bodies
//! only count and plant faults.

mod macros;
mod stages;

use core::marker::PhantomData;
use core::sync::atomic::AtomicU64;

use cleantest_contract::{GiveBack, Report, Sink, sut, verb};
use serde::Deserialize;

/// Memory every CPU can address.
pub enum Cpu0 {}
/// Memory only a device reaches.
pub enum DeviceOnly {}
/// A visibility a CPU can read.
pub trait CpuVisible {}
impl CpuVisible for Cpu0 {}

/// What a kind of memory is.
pub trait Kind: Clone + Report + Default + 'static {
    /// Who can see the bytes.
    type Visibility;
    /// Its page size in bytes.
    const PAGE: usize;
}
/// A kind the host allocates.
pub trait HostKind: Kind {}
/// A kind no device registers: its `quiesce` is safe.
pub trait NoRegistrations: Kind {}
/// A kind whose block can be named in a directory.
pub trait Nameable: Kind {}
/// A kind shared by file descriptor.
pub trait ByFd: Kind {}
/// A kind target `T` reaches.
pub trait Reaches<T>: Kind {
    /// The address `T` sees.
    type Address;
}

macro_rules! kinds {
    ($($(#[$m:meta])* $k:ident = $page:expr, $vis:ty; $($tr:ident),*);*) => {$(
        $(#[$m])*
        #[derive(Clone, Copy, Debug, Default)]
        pub struct $k;
        impl Report for $k {
            fn report(&self, out: Sink<'_>) {
                out.word(stringify!($k));
            }
        }
        impl Kind for $k {
            type Visibility = $vis;
            const PAGE: usize = $page;
        }
        $(impl $tr for $k {})*
    )*};
}
kinds!(
    /// Anonymous memory, base pages.
    Anon = 4096, Cpu0; HostKind, NoRegistrations;
    /// Huge pages from the hugetlb pool, 2 MiB.
    Hugetlb = 2 << 20, Cpu0; HostKind, NoRegistrations;
    /// A sealed memfd, base pages: named and shared by fd.
    Memfd = 4096, Cpu0; HostKind, NoRegistrations, Nameable, ByFd
);
/// A device's own memory:
/// no CPU view, and a device holds its address, so its `quiesce` is `unsafe`.
#[cfg(feature = "device")]
mod device {
    use super::{DeviceOnly, Kind, Report, Sink};
    /// A device's own memory.
    #[derive(Clone, Copy, Debug, Default)]
    pub struct Device;
    impl Report for Device {
        fn report(&self, out: Sink<'_>) {
            out.word("Device");
        }
    }
    impl Kind for Device {
        type Visibility = DeviceOnly;
        const PAGE: usize = 2 << 20;
    }
}
#[cfg(feature = "device")]
pub use device::Device;
impl<K: Kind> Reaches<Cpu> for K {
    type Address = u64;
}

macro_rules! markers {
    ($($(#[$m:meta])* $s:ident),*) => {$( $(#[$m])* #[derive(Debug)] pub enum $s {} )*};
}
markers!(
    /// Reserved: range and backing, nothing touched.
    Reserved,
    /// Placed: policy and advice applied.
    Placed,
    /// Populated: every page resident.
    Populated,
    /// Reachable: registered with its targets.
    Reachable,
    /// Primed: the owner's bytes are written.
    Primed,
    /// Live: published; others may open it.
    Live,
    /// Quiesced: declared unused.
    Quiesced,
    /// Mapped: attached by another process.
    Mapped,
    /// Held by its owner.
    Owner,
    /// Held read-only.
    Reader,
    /// Held writable through atomics.
    Sharer
);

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
#[derive(Clone, Debug, PartialEq, Eq, Report)]
pub enum AllocError {
    /// The hugetlb pool cannot back the block.
    HugePagesUnavailable {
        /// Pages needed.
        need: usize,
    },
    /// A system call failed.
    Os {
        /// Which.
        call: &'static str,
        /// Its errno.
        errno: i32,
    },
    /// The length is not a whole number of the kind's pages.
    Misaligned {
        /// The length asked for.
        len: usize,
        /// The kind's page.
        page: usize,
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
    /// A plan of `len` bytes.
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
        cleantest_contract::Bytes(&self.0[..self.0.len().min(8)]).report(out);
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
pub struct StageError<K: Kind, S, A = Owner> {
    block: Block<K, S, A>,
    error: AllocError,
}
impl<K: Kind, S, A> StageError<K, S, A> {
    /// The block and the refusal, so the caller can retry or release.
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
pub enum LinkError<K: Kind> {
    /// The name is taken; the block comes back, unnamed.
    Exists {
        /// The block, still primed.
        block: Block<K, Primed>,
    },
    /// The link failed; the block is released.
    Alloc(AllocError),
}
/// What a refused link reports.
#[derive(Debug, Report)]
pub enum LinkRefused {
    /// The name is taken.
    Exists,
    /// The link failed.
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

/// A hook's error: the hook's own account of why it failed.
#[derive(Debug)]
pub struct HookError(pub String);

/// What `lend` returns: the block, out of the owner's hands until it comes back.
pub struct Lent<T>(T);
impl<T> Lent<T> {
    /// The value, back.
    pub fn into_inner(self) -> T {
        self.0
    }
}

/// The bytes a CPU sees.
pub struct HostView<'a>(&'a [u8]);
impl HostView<'_> {
    /// Their length.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.0.len()
    }
    /// Whether there are none.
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
pub struct Cpu;

/// A hand-driven prime that failed.
pub enum PrimeError<K: Kind> {
    /// The hook failed; the block is back at `Reachable`.
    Hook {
        /// The block.
        block: Block<K, Reachable>,
        /// The hook's error.
        error: HookError,
    },
}

impl<K: Kind, S, A> Block<K, S, A> {
    fn to<T, B>(self) -> Block<K, T, B> {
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
            Stage::Place => AllocError::Os { call: "mbind", errno: 22 },
            Stage::Populate | Stage::Prime => AllocError::Os { call: "madvise", errno: 12 },
            Stage::Reach => AllocError::Os { call: "ibv_reg_mr", errno: 12 },
        })
    }
    fn advance<T>(mut self, at: Stage) -> Result<Block<K, T>, StageError<K, S, A>> {
        match self.fault(at) {
            Some(error) => Err(StageError { block: self, error }),
            None => Ok(self.to()),
        }
    }
}
