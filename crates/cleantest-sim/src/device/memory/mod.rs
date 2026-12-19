//! Device memory: whole pages the world owns, which a simulated library hands the program and
//! a simulated device reads and writes, and who sees which of its bytes.
//!
//! ```text
//!  the world: one memory file, mapped twice
//!    the program's address   read, write   what the library hands the program: `address()`
//!                            no access     for device-only memory, and for any once it is retired
//!    the engine's view       read, write   what a handle's methods reach, while any handle lives
//!
//!  the handles: `Clone + Send + Sync`, every clone the same memory, which ends once for all
//! ```
//!
//! Every access through a handle is checked (an offset past the end, or not a multiple of the
//! word's size, is a panic that names the memory), then made under the world's memory lock, a
//! leaf: one atomic load, store, swap or compare-and-swap of the word's width, or a run of bytes
//! one byte at a time. No method answers a reference. An access after [`DeviceMemory::retire`]
//! is a recorded failure of the test, and the step goes on: a read answers zero and a write
//! writes nothing.
//!
//! An access made through [`DeviceMemory::by`] names its agent, and the visibility log
//! ([`Agent`], [`Scope`], [`Flush`]) decides what each reader sees.

mod export;
mod fence;
mod gpus;
mod handle;
mod origin;
mod pins;
mod program;
mod region;
mod seen;
mod share;
mod side;
mod slice;
mod table;

use core::{
    fmt,
    ops::Range,
    ptr::NonNull,
    sync::atomic::{AtomicBool, AtomicU8, AtomicU16, AtomicU32, AtomicU64, Ordering},
};
use std::{
    os::fd::BorrowedFd,
    string::String,
    sync::{Arc, Mutex, Weak},
    vec,
    vec::Vec,
};

pub use self::{
    export::{Exported, Route},
    fence::Fence,
    gpus::{Bar1Charge, Bar1Error, Health},
    handle::DeviceMemories,
    origin::Origin,
    pins::PinnedPages,
    program::ProgramMemory,
    seen::{Agent, Scope},
    share::{Shared, SharedKind, SharedSemaphore},
    side::AgentView,
    table::Flush,
};
pub(crate) use self::{
    gpus::Gpu,
    seen::{CardWrites, Rules},
    table::Memories,
};
use self::{
    region::Pages,
    seen::{Kind, Seen, Write},
    slice::Cut,
};
use super::ProcessId;

/// How a device memory is mapped: made with [`MapOptions::new`] and its methods.
///
/// ```
/// use cleantest_sim::device::MapOptions;
///
/// let ring = MapOptions::new();
/// let vram = MapOptions::new().device_only().on("GPU-5e8f0d1c-0000-0000-0000-000000000000");
/// let bar = MapOptions::new().on("GPU-5e8f0d1c-0000-0000-0000-000000000000").write_combined();
/// # let _ = (ring, vram, bar);
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MapOptions {
    device_only: bool,
    device: Option<String>,
    write_combined: bool,
    queue_owned: bool,
}

impl MapOptions {
    /// Returns the defaults: memory the program may touch, of no device.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
    /// Makes the program's address one with no access: a GPU's device address, which faults on
    /// the host.
    #[must_use]
    pub fn device_only(mut self) -> Self {
        self.device_only = true;
        self
    }
    /// Places the memory on the GPU with this UUID (`world.host.devices[].gpu.uuid`): an import
    /// compares it, and the GPU's visibility knobs rule it.
    #[must_use]
    pub fn on(mut self, gpu: impl Into<String>) -> Self {
        self.device = Some(gpu.into());
        self
    }
    /// Makes host stores to it write-combined: held until a store fence.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[must_use]
    pub fn write_combined(mut self) -> Self {
        self.write_combined = true;
        self
    }
    /// Puts it under Vulkan's queue-family ownership: a queue family reads another agent's writes
    /// only once it has acquired them.
    #[must_use]
    pub fn queue_owned(mut self) -> Self {
        self.queue_owned = true;
        self
    }
}

/// One device memory, as the world keeps it.
pub(crate) struct Region {
    number: u64,
    /// The process whose addresses it is at.
    process: ProcessId,
    name: String,
    file: String,
    pages: Pages,
    device: Option<String>,
    device_only: bool,
    kind: Kind,
    retired: AtomicBool,
    /// Its process has ended: what another holds of it, a registration of its dma-buf, lives on.
    left: AtomicBool,
    world: Weak<Memories>,
    /// The live slices: taken alone, or inside the memory lock, never the other way.
    cuts: Mutex<Vec<Arc<Cut>>>,
    /// Exported as a dma-buf: a host access needs an open CPU bracket.
    bracketed: AtomicBool,
    /// The CPU brackets open on its exports.
    brackets: AtomicU32,
}

impl Region {
    pub(crate) const fn number(&self) -> u64 {
        self.number
    }
    pub(crate) fn name(&self) -> &str {
        &self.name
    }
    pub(crate) fn program_range(&self) -> Range<usize> {
        let start = self.pages.program().as_ptr().addr();
        start..start + self.pages.len()
    }
    pub(crate) fn is_retired(&self) -> bool {
        self.retired.load(Ordering::Acquire)
    }
    /// Retires it without a failure: the world's end.
    pub(crate) fn retire_quietly(&self) {
        if !self.retired.swap(true, Ordering::AcqRel) {
            self.pages.retire();
        }
    }
}

/// A handle on one device memory of a world.
///
/// `Clone + Send + Sync`: every clone is the same memory, which ends once, for every holder, at
/// [`DeviceMemory::retire`] or the world's end. Dropping a handle ends nothing.
#[derive(Clone)]
pub struct DeviceMemory {
    region: Arc<Region>,
    /// Where this handle starts in the region, and its length: the whole region, or a slice.
    base: usize,
    len: usize,
    /// The slice this handle is, with its own end.
    cut: Option<Arc<Cut>>,
    /// A handle on the whole region held for a slice (a registration of it): its writes into
    /// another live slice are the program's bug, named.
    of: Option<Arc<Cut>>,
}

impl fmt::Debug for DeviceMemory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "DeviceMemory({:?}, {} bytes)", self.name(), self.len)
    }
}

impl PartialEq for DeviceMemory {
    fn eq(&self, other: &Self) -> bool {
        let same = |a: &Option<Arc<Cut>>, b: &Option<Arc<Cut>>| match (a, b) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (a, b) => a.is_none() && b.is_none(),
        };
        Arc::ptr_eq(&self.region, &other.region) && same(&self.cut, &other.cut) && same(&self.of, &other.of)
    }
}

impl Eq for DeviceMemory {}

/// A word an access is made at: its width and its atomic.
pub(crate) trait Word: Copy + Default {
    const SIZE: usize;
    /// # Safety
    /// `at` is aligned for the word and valid for reads and writes for as long as the call.
    unsafe fn load(at: *mut u8) -> Self;
    /// # Safety
    /// As [`Word::load`].
    unsafe fn store(at: *mut u8, v: Self);
    /// # Safety
    /// As [`Word::load`].
    unsafe fn swap(at: *mut u8, v: Self) -> Self;
    /// # Safety
    /// As [`Word::load`].
    unsafe fn exchange(at: *mut u8, current: Self, new: Self) -> Result<Self, Self>;
    fn bytes(self) -> [u8; 8];
    fn from_ne_slice(bytes: &[u8]) -> Self;
}

macro_rules! words {
    ($($t:ty => $a:ty),* $(,)?) => {$(
        impl Word for $t {
            const SIZE: usize = size_of::<$t>();
            unsafe fn load(at: *mut u8) -> Self {
                // SAFETY: the caller's: aligned and valid; every access to it is atomic.
                unsafe { <$a>::from_ptr(at.cast()) }.load(Ordering::Acquire)
            }
            unsafe fn store(at: *mut u8, v: Self) {
                // SAFETY: as in `load`.
                unsafe { <$a>::from_ptr(at.cast()) }.store(v, Ordering::Release);
            }
            unsafe fn swap(at: *mut u8, v: Self) -> Self {
                // SAFETY: as in `load`.
                unsafe { <$a>::from_ptr(at.cast()) }.swap(v, Ordering::AcqRel)
            }
            unsafe fn exchange(at: *mut u8, current: Self, new: Self) -> Result<Self, Self> {
                // SAFETY: as in `load`.
                unsafe { <$a>::from_ptr(at.cast()) }.compare_exchange(current, new, Ordering::AcqRel, Ordering::Acquire)
            }
            fn bytes(self) -> [u8; 8] {
                let mut out = [0; 8];
                out[..Self::SIZE].copy_from_slice(&self.to_ne_bytes());
                out
            }
            fn from_ne_slice(bytes: &[u8]) -> Self {
                let mut b = [0; size_of::<$t>()];
                b.copy_from_slice(&bytes[..Self::SIZE]);
                <$t>::from_ne_bytes(b)
            }
        }
    )*};
}

words!(u8 => AtomicU8, u16 => AtomicU16, u32 => AtomicU32, u64 => AtomicU64);

/// Who made an access, for the log: an agent and its scope, or the engine's own access, which
/// every reader sees at once.
pub(crate) type Tag = Option<(Agent, Scope)>;

impl DeviceMemory {
    pub(crate) fn map(whose: (&Arc<Memories>, ProcessId), name: &str, file: &str, bytes: usize, how: MapOptions) -> Self {
        let page = page_size();
        let len = bytes.max(1).div_ceil(page) * page;
        let pages = Pages::map(name, len, how.device_only).unwrap_or_else(|e| panic!("device memory `{name}` ({len} bytes): {e}"));
        Self::over(whose, name, file, pages, how)
    }

    fn over((world, process): (&Arc<Memories>, ProcessId), name: &str, file: &str, pages: Pages, how: MapOptions) -> Self {
        let kind = Kind {
            rules: world.rules(how.device.as_deref()),
            gpu: how.device.is_some(),
            write_combined: how.write_combined,
            queue_owned: how.queue_owned,
        };
        let region = Arc::new(Region {
            number: world.number(),
            process,
            name: String::from(name),
            file: String::from(file),
            pages,
            device: how.device,
            device_only: how.device_only,
            kind,
            retired: AtomicBool::new(false),
            left: AtomicBool::new(false),
            world: Arc::downgrade(world),
            cuts: Mutex::default(),
            bracketed: AtomicBool::new(false),
            brackets: AtomicU32::new(0),
        });
        world.keep(&region);
        Self::whole(region)
    }

    /// The memory file under its pages, for a dma-buf export; `None` under Miri.
    pub(crate) fn backing(&self) -> Option<BorrowedFd<'_>> {
        self.region.pages.fd()
    }
    /// Where this handle starts in its region.
    pub(crate) const fn offset(&self) -> usize {
        self.base
    }
    /// `range` of this handle as a range of its region.
    pub(crate) fn region_range(&self, range: &Range<usize>) -> (usize, usize) {
        (self.base + range.start, self.base + range.end)
    }

    pub(crate) fn whole(region: Arc<Region>) -> Self {
        let len = region.pages.len();
        Self {
            region,
            base: 0,
            len,
            cut: None,
            of: None,
        }
    }

    /// Returns the name it was mapped with, as reports print it (a slice's own name).
    #[must_use]
    pub fn name(&self) -> &str {
        self.cut.as_ref().map_or(&self.region.name, |c| &c.name)
    }
    /// Returns the library file whose fake mapped it.
    #[must_use]
    pub fn file(&self) -> &str {
        &self.region.file
    }
    /// Returns its length in bytes: whole pages, at least one.
    #[must_use]
    #[expect(clippy::len_without_is_empty, reason = "a device memory has at least one page")]
    pub fn len(&self) -> usize {
        self.len
    }
    /// Returns the address the library hands the program, at the start of a page. Reading
    /// through it is the program's, in `unsafe` code; for device-only memory it faults.
    ///
    /// The pages stay mapped while the world runs and any handle lives; after [`retire`] or
    /// the world's end they have no access, and once the world has ended and every handle has
    /// dropped they are unmapped and the address may be reused. No Rust reference into them
    /// may be held across a retire.
    ///
    /// [`retire`]: DeviceMemory::retire
    #[must_use]
    pub fn address(&self) -> NonNull<u8> {
        self.region.pages.program().map_addr(|a| a.saturating_add(self.base))
    }
    /// Returns the UUID of the GPU whose memory it is, if any.
    #[must_use]
    pub fn device(&self) -> Option<&str> {
        self.region.device.as_deref()
    }
    /// Returns whether the program may not touch it.
    #[must_use]
    pub fn is_device_only(&self) -> bool {
        self.region.device_only
    }
    /// Returns whether host stores to it are write-combined.
    #[must_use]
    pub fn is_write_combined(&self) -> bool {
        self.region.kind.write_combined
    }

    /// Ends the memory for every holder: the program's address loses its access, and a later
    /// access through any handle is a recorded failure. Again, nothing. On a slice, ends the
    /// slice only: its range may be sliced again, and a holder of the whole memory still reaches it.
    pub fn retire(&self) {
        if let Some(cut) = &self.cut {
            self.retire_slice(cut);
            return;
        }
        let Some(world) = self.region.world.upgrade() else { return };
        let _seen = world.lock();
        self.region.retire_quietly();
    }
    /// Returns whether it has ended.
    #[must_use]
    pub fn is_retired(&self) -> bool {
        self.region.retired.load(Ordering::Acquire) || self.cut.as_ref().is_some_and(|c| c.retired.load(Ordering::Acquire))
    }

    /// Returns an access as `agent` at system scope: what it writes and reads the visibility
    /// log rules.
    #[must_use]
    pub fn by(&self, agent: Agent) -> AgentView<'_> {
        AgentView::new(self, agent)
    }

    /// Makes `writer`'s writes to this memory's world visible to `reader`: a fence the family's
    /// fake knows the device makes (a host wait on a GPU event publishes `Gpu → Host`).
    pub fn publish(&self, writer: Agent, reader: Agent) {
        if let Some(world) = self.region.world.upgrade() {
            world.publish(writer, reader);
        }
    }
    /// A store fence by the calling thread (`sfence`): its write-combined stores to every
    /// memory of the world reach every reader.
    pub fn store_fence(&self) {
        if let Some(world) = self.region.world.upgrade() {
            world.fence();
        }
    }

    /// Checks an access of `size` bytes at `offset`, aligned to `align`, before any lock.
    #[track_caller]
    fn check(&self, offset: usize, size: usize, align: usize) {
        let end = offset.checked_add(size);
        assert!(
            end.is_some_and(|e| e <= self.len()),
            "device memory `{}`: an access of {size} bytes at offset {offset} is past its end ({} bytes)",
            self.name(),
            self.len()
        );
        assert!(
            (self.base + offset).is_multiple_of(align),
            "device memory `{}`: a {size}-byte word at offset {offset} is not aligned",
            self.name()
        );
    }

    /// Runs `f` under the memory lock, or records the failure of a touch after retirement and
    /// answers `None`. `None` too once the world has ended, with nothing recorded.
    #[track_caller]
    fn under<R>(&self, what: &str, agent: Option<Agent>, write: Option<Range<usize>>, f: impl FnOnce(&mut Seen, *mut u8) -> R) -> Option<R> {
        let world = self.region.world.upgrade()?;
        let mut seen = world.lock();
        // `end` sets the flag under this lock: checked here, no access meets a retired page.
        if world.is_ended() {
            return None;
        }
        if self.region.retired.load(Ordering::Acquire) {
            drop(seen);
            world.fail(&self.region.name, format_args!("{what} `{}`, retired device memory", self.region.name));
            return None;
        }
        if let Some(cut) = self.cut.as_ref().filter(|c| c.retired.load(Ordering::Acquire)) {
            drop(seen);
            world.fail(&cut.name, format_args!("{what} `{}`, a retired slice of `{}`", cut.name, self.region.name));
            return None;
        }
        let trespass = write.as_ref().and_then(|w| self.trespass(w));
        let r = f(&mut seen, self.region.pages.engine().as_ptr().wrapping_add(self.base));
        drop(seen);
        if let (Some(other), Some(of)) = (trespass, &self.of) {
            world.fail(
                &of.name,
                format_args!("the registration of `{}` wrote `{other}`, another allocation in its chunk `{}`", of.name, self.region.name),
            );
        }
        if agent == Some(Agent::Host) && self.region.unbracketed() {
            world.fail(self.name(), format_args!("the host {what} `{}` outside a DMA_BUF_IOCTL_SYNC bracket", self.name()));
        }
        if let (Some(a), Some(w)) = (agent, write) {
            world.after_write(a, self.region.number, &(self.base + w.start..self.base + w.end));
        }
        Some(r)
    }

    #[track_caller]
    pub(crate) fn load<W: Word>(&self, offset: usize, reader: Option<Agent>) -> W {
        self.check(offset, W::SIZE, W::SIZE);
        let region = self.region.number;
        self.under("read from", reader, None, |seen, base| {
            // SAFETY: `check` put the word inside the engine's view, aligned; the view lives as
            // long as this handle.
            let v = unsafe { W::load(base.wrapping_add(offset)) };
            let Some(reader) = reader else { return v };
            let mut b = v.bytes();
            seen.overlay(reader, region, self.base + offset, &mut b[..W::SIZE]);
            W::from_ne_slice(&b)
        })
        .unwrap_or_default()
    }

    #[track_caller]
    pub(crate) fn store<W: Word>(&self, offset: usize, v: W, tag: Tag) {
        self.check(offset, W::SIZE, W::SIZE);
        self.under("wrote to", tag.map(|t| t.0), Some(offset..offset + W::SIZE), |seen, base| {
            let at = base.wrapping_add(offset);
            // SAFETY: as in `load`.
            let old = unsafe { W::load(at) }.bytes();
            self.log(seen, tag, offset, &old[..W::SIZE]);
            // SAFETY: as in `load`.
            unsafe { W::store(at, v) };
        });
    }

    #[track_caller]
    pub(crate) fn copy_out(&self, offset: usize, into: &mut [u8], reader: Option<Agent>) {
        self.check(offset, into.len(), 1);
        let region = self.region.number;
        let done = self.under("read from", reader, None, |seen, base| {
            for (i, b) in into.iter_mut().enumerate() {
                // SAFETY: `check` put the run inside the engine's view.
                *b = unsafe { u8::load(base.wrapping_add(offset + i)) };
            }
            if let Some(reader) = reader {
                seen.overlay(reader, region, self.base + offset, into);
            }
        });
        if done.is_none() {
            into.fill(0);
        }
    }

    #[track_caller]
    pub(crate) fn copy_in(&self, offset: usize, from: &[u8], tag: Tag) {
        self.check(offset, from.len(), 1);
        self.under("wrote to", tag.map(|t| t.0), Some(offset..offset + from.len()), |seen, base| {
            if tag.is_some() || !seen.is_empty() {
                let mut old = vec![0; from.len()];
                for (i, b) in old.iter_mut().enumerate() {
                    // SAFETY: `check` put the run inside the engine's view.
                    *b = unsafe { u8::load(base.wrapping_add(offset + i)) };
                }
                self.log(seen, tag, offset, &old);
            }
            for (i, &b) in from.iter().enumerate() {
                // SAFETY: as above.
                unsafe { u8::store(base.wrapping_add(offset + i), b) };
            }
        });
    }

    fn log(&self, seen: &mut Seen, tag: Tag, offset: usize, old: &[u8]) {
        match tag {
            Some((writer, scope)) => seen.write(&Write {
                region: self.region.number,
                kind: self.region.kind,
                writer,
                scope,
                offset: self.base + offset,
                old,
                thread: table::this_thread(),
            }),
            None if !seen.is_empty() => seen.clear(self.region.number, self.base + offset..self.base + offset + old.len()),
            None => {}
        }
    }

    /// Reads one byte, with `Acquire`, as the engine sees it: the latest.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[must_use]
    #[track_caller]
    pub fn read_u8(&self, offset: usize) -> u8 {
        self.load(offset, None)
    }
    /// Reads one 16-bit word.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[must_use]
    #[track_caller]
    pub fn read_u16(&self, offset: usize) -> u16 {
        self.load(offset, None)
    }
    /// Reads one 32-bit word.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[must_use]
    #[track_caller]
    pub fn read_u32(&self, offset: usize) -> u32 {
        self.load(offset, None)
    }
    /// Reads one 64-bit word.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[must_use]
    #[track_caller]
    pub fn read_u64(&self, offset: usize) -> u64 {
        self.load(offset, None)
    }
    /// Writes one byte, with `Release`, visible to every reader at once.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn write_u8(&self, offset: usize, value: u8) {
        self.store(offset, value, None);
    }
    /// Writes one 16-bit word.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn write_u16(&self, offset: usize, value: u16) {
        self.store(offset, value, None);
    }
    /// Writes one 32-bit word.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn write_u32(&self, offset: usize, value: u32) {
        self.store(offset, value, None);
    }
    /// Writes one 64-bit word.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn write_u64(&self, offset: usize, value: u64) {
        self.store(offset, value, None);
    }
    /// Takes a 32-bit register: one `AcqRel` swap that leaves 0.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[must_use]
    #[track_caller]
    pub fn take_u32(&self, offset: usize) -> u32 {
        self.check(offset, 4, 4);
        // SAFETY: `check` put the word inside the engine's view, aligned.
        self.under("took from", None, Some(offset..offset + 4), |_, base| unsafe { u32::swap(base.wrapping_add(offset), 0) })
            .unwrap_or_default()
    }
    /// Takes a 64-bit register.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[must_use]
    #[track_caller]
    pub fn take_u64(&self, offset: usize) -> u64 {
        self.check(offset, 8, 8);
        // SAFETY: as in `take_u32`.
        self.under("took from", None, Some(offset..offset + 8), |_, base| unsafe { u64::swap(base.wrapping_add(offset), 0) })
            .unwrap_or_default()
    }
    /// Compares and swaps a 16-bit word, `AcqRel`. On retired memory it writes nothing and
    /// answers `Ok(current)`, so a retry loop ends.
    ///
    /// # Errors
    ///
    /// What the word holds, when that is not `current`.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn compare_exchange_u16(&self, offset: usize, current: u16, new: u16) -> Result<u16, u16> {
        self.exchange(offset, current, new)
    }
    /// Compares and swaps a 32-bit word.
    ///
    /// # Errors
    ///
    /// What the word holds, when that is not `current`.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn compare_exchange_u32(&self, offset: usize, current: u32, new: u32) -> Result<u32, u32> {
        self.exchange(offset, current, new)
    }
    /// Compares and swaps a 64-bit word.
    ///
    /// # Errors
    ///
    /// What the word holds, when that is not `current`.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn compare_exchange_u64(&self, offset: usize, current: u64, new: u64) -> Result<u64, u64> {
        self.exchange(offset, current, new)
    }
    #[track_caller]
    fn exchange<W: Word>(&self, offset: usize, current: W, new: W) -> Result<W, W> {
        self.check(offset, W::SIZE, W::SIZE);
        self.under("swapped in", None, Some(offset..offset + W::SIZE), |seen, base| {
            // SAFETY: `check` put the word inside the engine's view, aligned.
            let r = unsafe { W::exchange(base.wrapping_add(offset), current, new) };
            if r.is_ok() && !seen.is_empty() {
                seen.clear(self.region.number, self.base + offset..self.base + offset + W::SIZE);
            }
            r
        })
        .unwrap_or(Ok(current))
    }
    /// Copies bytes out, as one access however long.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn read_bytes(&self, offset: usize, into: &mut [u8]) {
        self.copy_out(offset, into, None);
    }
    /// Copies bytes in, as one access, visible to every reader at once.
    ///
    /// # Panics
    ///
    /// When `offset` (and the length) runs past the end, or a word is misaligned for its width.
    #[track_caller]
    pub fn write_bytes(&self, offset: usize, from: &[u8]) {
        self.copy_in(offset, from, None);
    }
}

/// The host's page size.
pub(crate) fn page_size() -> usize {
    #[cfg(not(miri))]
    {
        cleantest_process::kernel::page_size()
    }
    #[cfg(miri)]
    {
        4096
    }
}
