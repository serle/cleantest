//! The kinds of memory a block holds, the visibility of each, and the stage and holder markers.

use cleantest_contract::{Report, Sink};

use super::Cpu;

/// Memory every CPU can address.
#[derive(Debug)]
pub enum Cpu0 {}
/// Memory only a device reaches.
#[derive(Debug)]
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
/// A device's own memory, in a module gated by its feature: no CPU view, and a device holds
/// its address, so its `quiesce` is `unsafe`.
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
