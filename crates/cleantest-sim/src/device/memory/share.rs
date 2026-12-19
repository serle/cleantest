//! What one simulated library makes and another opens, in this process or the next: device memory
//! and semaphores, each behind a descriptor.
//!
//! ```text
//!  one library, process A                       another library, or process B
//!  export_shared(&vram)     ──▶ descriptor ──▶  shared(fd)   what it is, who made it, whose card
//!  export_semaphore(&done)        (a socket,    import_shared("vram", fd, how)
//!                                  a fork)      import_semaphore("done", fd)
//!
//!  the memory file:  [ the memory's pages | one page that says what they are ]
//! ```
//!
//! Each opener has its own mapping, which ends alone: one library's free takes nothing from the
//! other. The bytes are one, so a write through either is at once what the other reads, and the
//! log of who sees what is each mapping's own.

#[cfg(not(miri))]
use std::os::fd::AsFd as _;
use std::{
    io,
    os::fd::{BorrowedFd, OwnedFd},
    string::String,
};

use super::{DeviceMemories, DeviceMemory, MapOptions};
use crate::device::{Want, Watch};

/// What stands behind a descriptor that a simulated library exported.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum SharedKind {
    /// A run of device memory.
    Memory,
    /// A semaphore whose value only grows.
    Timeline,
    /// A semaphore that is signalled or not, and that one wait takes.
    Binary,
}

/// What a descriptor says of itself: read with [`DeviceMemories::shared`] before it is imported,
/// so a library refuses what its real one refuses.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct Shared {
    /// What it is.
    pub kind: SharedKind,
    /// The file of the library that exported it: `libtoy.so.1`.
    pub maker: String,
    /// The UUID of the GPU its bytes are on.
    pub device: Option<String>,
    /// How many bytes of memory it is, in whole pages.
    pub len: usize,
}

/// A semaphore that the work of two libraries, or of two processes, signals and waits for.
///
/// A card's work waits with [`SharedSemaphore::watch`], then, once the watch holds, calls
/// [`SharedSemaphore::take`], which a binary semaphore answers `true` to one waiter only.
///
/// ```no_run
/// # fn f(e: &cleantest_sim::provider::Provider<'_>) -> std::io::Result<()> {
/// use cleantest_sim::device::SharedKind;
///
/// let done = e.memories().new_semaphore("done", SharedKind::Timeline);
/// let fd = e.memories().export_semaphore(&done)?;
/// // .. in the other library:
/// let theirs = e.memories().import_semaphore("done", std::os::fd::AsFd::as_fd(&fd))?;
/// done.signal(3);
/// assert!(theirs.take(3));
/// # Ok(()) }
/// ```
#[derive(Clone, Debug)]
pub struct SharedSemaphore {
    kind: SharedKind,
    word: DeviceMemory,
}

impl SharedSemaphore {
    /// Returns whether it is a timeline or a binary one.
    #[must_use]
    pub const fn kind(&self) -> SharedKind {
        self.kind
    }
    /// Returns a timeline's value; of a binary one, 1 when it is signalled.
    #[must_use]
    pub fn value(&self) -> u64 {
        self.word.read_u64(0)
    }
    /// Raises a timeline to `value`, or signals a binary one, whose `value` is not read.
    ///
    /// Returns whether it changed: a timeline that has reached `value` and a binary semaphore
    /// that is already signalled do not, which a program is told is its error.
    #[must_use = "a signal that changes nothing is the program's error"]
    pub fn signal(&self, value: u64) -> bool {
        if self.kind == SharedKind::Binary {
            return self.word.compare_exchange_u64(0, 0, 1).is_ok();
        }
        let mut now = self.value();
        while now < value {
            match self.word.compare_exchange_u64(0, now, value) {
                Ok(_) => return true,
                Err(other) => now = other,
            }
        }
        false
    }
    /// Passes a wait if it may pass now: a timeline at `value` or past it, and a binary
    /// semaphore that is signalled, which no longer is.
    #[must_use = "`false` is a wait that has not passed"]
    pub fn take(&self, value: u64) -> bool {
        match self.kind {
            SharedKind::Binary => self.word.compare_exchange_u64(0, 1, 0).is_ok(),
            _ => self.value() >= value,
        }
    }
    /// Returns a watch on the instant a wait for `value` may pass, for
    /// [`Outbox::when`](crate::device::Outbox::when).
    #[must_use]
    pub fn watch(&self, value: u64) -> Watch {
        let want = if self.kind == SharedKind::Binary { Want::Equal(1) } else { Want::AtLeast(value) };
        self.word.watch_u64(0, want)
    }
    /// Ends this library's hold on it. One that another library or process opened stays theirs.
    pub fn retire(&self) {
        self.word.retire();
    }
}

impl DeviceMemory {
    /// Returns whether the two are the same bytes: one handle, or one imported from what the other
    /// was exported as, in whatever process.
    #[must_use]
    pub fn is_same_bytes(&self, other: &Self) -> bool {
        #[cfg(not(miri))]
        let same = {
            let file = |m: &Self| m.backing().and_then(|b| note::file(b).ok());
            file(self).is_some_and(|f| file(other) == Some(f))
        };
        #[cfg(miri)]
        let same = false;
        self == other || same
    }
}

impl DeviceMemories<'_> {
    /// Returns a descriptor of `memory` for another library, or another process of the test, to
    /// import with [`DeviceMemories::import_shared`]. It keeps the bytes, not the handle:
    /// `memory` may be retired while the descriptor is open.
    ///
    /// # Errors
    ///
    /// The host's refusal of the descriptor; `Unsupported` under Miri, which has no memory file.
    pub fn export_shared(&self, memory: &DeviceMemory) -> io::Result<OwnedFd> {
        Self::export(memory, SharedKind::Memory)
    }

    /// Returns what `fd` says it is.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a descriptor that no simulated library exported; the host's refusal of
    /// a number that is not open; `Unsupported` under Miri.
    pub fn shared(&self, fd: BorrowedFd<'_>) -> io::Result<Shared> {
        note::read(fd).map(|(shared, _)| shared)
    }

    /// Returns the memory that `fd` was exported from, mapped as `how` says: the handle this
    /// library has on it in this process while that lives, and otherwise a mapping of the same
    /// bytes, which stay when the process that exported them ends. `fd` stays the
    /// caller's.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a descriptor that is not of exported memory; the host's refusal of the
    /// mapping; `Unsupported` under Miri.
    pub fn import_shared(&self, name: &str, fd: BorrowedFd<'_>, how: MapOptions) -> io::Result<DeviceMemory> {
        let (shared, file) = note::read(fd)?;
        if shared.kind != SharedKind::Memory {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        self.open(name, fd, (shared.len, file), how)
    }

    /// Makes a semaphore that no one has signalled. `name` is for a person to read.
    ///
    /// # Panics
    ///
    /// For [`SharedKind::Memory`], which is no semaphore.
    #[must_use]
    pub fn new_semaphore(&self, name: &str, kind: SharedKind) -> SharedSemaphore {
        assert!(kind != SharedKind::Memory, "`{name}`: a semaphore is a timeline or a binary one");
        let word = self.map_device_only(name, size_of::<u64>());
        SharedSemaphore { kind, word }
    }

    /// Returns a descriptor of `semaphore`, as [`DeviceMemories::export_shared`] does of memory.
    ///
    /// # Errors
    ///
    /// The host's refusal of the descriptor; `Unsupported` under Miri.
    pub fn export_semaphore(&self, semaphore: &SharedSemaphore) -> io::Result<OwnedFd> {
        Self::export(&semaphore.word, semaphore.kind)
    }

    /// Returns the semaphore that `fd` was exported from. `fd` stays the caller's.
    ///
    /// # Errors
    ///
    /// `InvalidInput` for a descriptor that is not of an exported semaphore; the host's refusal
    /// of the mapping; `Unsupported` under Miri.
    pub fn import_semaphore(&self, name: &str, fd: BorrowedFd<'_>) -> io::Result<SharedSemaphore> {
        let (shared, file) = note::read(fd)?;
        if shared.kind == SharedKind::Memory {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let word = self.open(name, fd, (shared.len, file), MapOptions::new().device_only())?;
        Ok(SharedSemaphore { kind: shared.kind, word })
    }

    fn export(memory: &DeviceMemory, kind: SharedKind) -> io::Result<OwnedFd> {
        let fd = memory.backing().ok_or(io::ErrorKind::Unsupported)?.try_clone_to_owned()?;
        // Memory opened from a descriptor keeps the note of who made it.
        #[cfg(not(miri))]
        if note::read(fd.as_fd()).is_err() {
            note::write(&fd, memory, kind)?;
        }
        #[cfg(miri)]
        let _ = kind;
        Ok(fd)
    }

    #[cfg(not(miri))]
    fn open(&self, name: &str, fd: BorrowedFd<'_>, (len, file): (usize, note::File), how: MapOptions) -> io::Result<DeviceMemory> {
        let same = |m: &DeviceMemory| m.file() == self.file && m.region.process == self.process && m.backing().and_then(|b| note::file(b).ok()) == Some(file);
        if let Some(own) = self.world.whose(same) {
            return Ok(own);
        }
        let pages = super::Pages::over(fd.try_clone_to_owned()?, len, how.device_only)?;
        Ok(DeviceMemory::over((self.world, self.process), name, self.file, pages, how))
    }

    #[cfg(miri)]
    fn open(&self, _: &str, _: BorrowedFd<'_>, _: (usize, note::File), _: MapOptions) -> io::Result<DeviceMemory> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(miri)]
mod note {
    use std::{io, os::fd::BorrowedFd};

    pub(super) type File = (u64, u64);

    pub(super) fn read(_: BorrowedFd<'_>) -> io::Result<(super::Shared, File)> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

/// The page after a shared memory's own, which says what it is.
#[cfg(not(miri))]
mod note {
    use std::{
        format, fs, io,
        os::{
            fd::{AsFd as _, AsRawFd as _, BorrowedFd, OwnedFd},
            unix::fs::{FileExt as _, MetadataExt as _},
        },
        string::String,
        vec,
    };

    use super::{DeviceMemory, Shared, SharedKind};

    /// Which file: its device and inode.
    pub(super) type File = (u64, u64);

    const PAGE: usize = 4096;
    const FIRST: &str = "cleantest shared";
    const KINDS: [(&str, SharedKind); 3] = [("memory", SharedKind::Memory), ("timeline", SharedKind::Timeline), ("binary", SharedKind::Binary)];

    pub(super) fn file(fd: BorrowedFd<'_>) -> io::Result<File> {
        let is = fs::metadata(format!("/proc/self/fd/{}", fd.as_raw_fd()))?;
        Ok((is.dev(), is.ino()))
    }

    pub(super) fn write(fd: &OwnedFd, memory: &DeviceMemory, kind: SharedKind) -> io::Result<()> {
        let what = KINDS.iter().find(|(_, k)| *k == kind).map_or("", |(name, _)| name);
        let text = format!("{FIRST}\n{what}\n{}\n{}\n", memory.file(), memory.device().unwrap_or(""));
        let mut page = vec![0; PAGE];
        let text = text.as_bytes();
        page.get_mut(..text.len()).ok_or(io::ErrorKind::InvalidInput)?.copy_from_slice(text);
        fs::File::from(fd.as_fd().try_clone_to_owned()?).write_all_at(&page, memory.region.pages.len() as u64)
    }

    pub(super) fn read(fd: BorrowedFd<'_>) -> io::Result<(Shared, File)> {
        let not = || io::Error::from(io::ErrorKind::InvalidInput);
        let path = format!("/proc/self/fd/{}", fd.as_raw_fd());
        // Looked at before it is read: a program may hand over anything, a pipe among them.
        if !fs::read_link(&path)?.to_string_lossy().starts_with("/memfd:cleantest device memory") {
            return Err(not());
        }
        let is = fs::metadata(&path)?;
        let len = usize::try_from(is.len()).ok().and_then(|l| l.checked_sub(PAGE)).ok_or_else(not)?;
        let mut page = vec![0; PAGE];
        fs::File::from(fd.try_clone_to_owned()?).read_exact_at(&mut page, len as u64)?;
        let text = String::from_utf8_lossy(&page);
        let mut lines = text.split('\n');
        if lines.next() != Some(FIRST) {
            return Err(not());
        }
        let (what, maker, device) = (lines.next().unwrap_or_default(), lines.next().unwrap_or_default(), lines.next().unwrap_or_default());
        let kind = KINDS.iter().find(|(name, _)| *name == what).ok_or_else(not)?.1;
        let shared = Shared {
            kind,
            maker: maker.into(),
            device: (!device.is_empty()).then(|| device.into()),
            len,
        };
        Ok((shared, (is.dev(), is.ino())))
    }
}
