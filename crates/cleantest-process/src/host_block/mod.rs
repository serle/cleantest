//! The host block: the machine's shared state in `<world>/host`, two copies under one robust
//! writer lock, so every participant projects the same machine and a reader never waits on a
//! writer.
//!
//! ```text
//!  HostBlock (one 64-byte header line, then the lock, then the copies)
//!    magic, layout_version, words      checked by every participant at map time
//!    lock                              robust, process-shared, NORMAL
//!    copies: active, copy[0], copy[1]  each copy: seq (odd while rewritten), words
//! ```
//!
//! A model checker tried every interleaving of writers that stop or die at any step and a reader:
//! no read is torn, every published copy adds up, and the reader finishes even beside a writer
//! stopped for good.

#[cfg(not(loom))]
use std::{
    io,
    path::Path,
    string::{String, ToString},
};

#[cfg(not(loom))]
use thiserror::Error;

#[cfg(not(loom))]
use super::mapped::MappedBlock;
#[cfg(not(loom))]
use crate::mutex::RobustMutex;
#[cfg(not(loom))]
pub use crate::mutex::Taken;
pub use crate::seqlock::Copies;

/// The words each copy holds.
pub const HOST_WORDS: usize = 32;
/// [`HOST_WORDS`] as the header stores it.
#[cfg(not(loom))]
#[expect(clippy::cast_possible_truncation, reason = "32 fits a u32")]
const HOST_WORDS_FIELD: u32 = HOST_WORDS as u32;
/// The first word of every host block: `cleantest` then `HOST`, as bytes.
#[cfg(not(loom))]
const MAGIC: u64 = u64::from_le_bytes(*b"ctHOSTb1");
/// The layout this code reads; a block of another is refused at map time.
#[cfg(not(loom))]
const LAYOUT_VERSION: u32 = 1;

/// The block as it sits in the file.
#[cfg(not(loom))]
#[repr(C, align(64))]
pub struct HostBlock {
    magic: u64,
    layout_version: u32,
    words: u32,
    lock: RobustMutex,
    copies: Copies<HOST_WORDS>,
}

/// Why a participant could not map a world's host block.
#[cfg(not(loom))]
#[derive(Debug, Error)]
pub enum HostBlockError {
    /// The file could not be created, opened or mapped.
    #[error("the host block {path}: {source}")]
    Io {
        /// The block's file.
        path: String,
        /// What the system call answered.
        source: io::Error,
    },
    /// The file holds a block another layout wrote (a stale world, or another cleantest).
    #[error("the host block {path} has magic {magic:#x}, layout {layout}, {words} words; this build reads layout {LAYOUT_VERSION}, {HOST_WORDS} words")]
    Layout {
        /// The block's file.
        path: String,
        /// The magic found.
        magic: u64,
        /// The layout version found.
        layout: u32,
        /// The word count found.
        words: u32,
    },
}

#[cfg(not(loom))]
impl HostBlock {
    /// Creates `<world>/host` with `words` in both copies, its lock initialised before any other
    /// process exists.
    ///
    /// # Errors
    ///
    /// [`HostBlockError::Io`] when the file cannot be created or mapped, or the lock initialised.
    pub fn create(path: &Path, words: [u64; HOST_WORDS]) -> Result<MappedBlock<Self>, HostBlockError> {
        let io = |source| HostBlockError::Io {
            path: path.display().to_string(),
            source,
        };
        let init = Self {
            magic: MAGIC,
            layout_version: LAYOUT_VERSION,
            words: HOST_WORDS_FIELD,
            lock: RobustMutex::unset(),
            copies: Copies::new(words),
        };
        // SAFETY: `HostBlock` is `#[repr(C)]` integers, atomics and a C mutex, valid for any bits,
        // and after creation touched only through atomics and `pthread_mutex_*`.
        let block = unsafe { MappedBlock::create(path, init) }.map_err(io)?;
        // SAFETY: the lock is at its final address in the new mapping, and no other process has
        // mapped the file yet.
        unsafe { block.lock.init() }.map_err(io)?;
        Ok(block)
    }
    /// Maps an existing `<world>/host`, checking its magic and layout.
    ///
    /// # Errors
    ///
    /// [`HostBlockError::Io`] when it cannot be mapped; [`HostBlockError::Layout`] when another
    /// layout wrote it.
    pub fn join(path: &Path) -> Result<MappedBlock<Self>, HostBlockError> {
        // SAFETY: as in `create`: any bits are a valid `HostBlock`, touched only through atomics
        // and `pthread_mutex_*`; the header is checked below before anything else is read.
        let block = unsafe { MappedBlock::<Self>::join(path) }.map_err(|source| HostBlockError::Io {
            path: path.display().to_string(),
            source,
        })?;
        if block.magic != MAGIC || block.layout_version != LAYOUT_VERSION || block.words != HOST_WORDS_FIELD {
            return Err(HostBlockError::Layout {
                path: path.display().to_string(),
                magic: block.magic,
                layout: block.layout_version,
                words: block.words,
            });
        }
        Ok(block)
    }
    /// Reads the machine's words, whole.
    pub fn read(&self) -> [u64; HOST_WORDS] {
        self.copies.read()
    }
    /// Changes the machine's words under the writer lock; `Taken::OwnerDied` when the last
    /// writer died holding it (its unfinished copy was never published, so nothing is lost).
    ///
    /// # Errors
    ///
    /// When the lock cannot be taken.
    pub fn write(&self, change: impl FnOnce(&mut [u64; HOST_WORDS])) -> io::Result<Taken> {
        let (_held, taken) = self.lock.lock()?;
        // SAFETY: this thread holds the writer lock, so no other write of the copies runs, in
        // any process.
        unsafe { self.copies.write(change) };
        Ok(taken)
    }
}
