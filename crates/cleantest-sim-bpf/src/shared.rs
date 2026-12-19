//! The memory of an array or an arena: a file mapped here, which the program maps too, so every
//! access is atomic.

use core::{
    ptr::{self, NonNull},
    sync::atomic::{AtomicU8, AtomicU64, Ordering},
};
use std::{
    io,
    os::fd::{AsRawFd as _, FromRawFd as _, OwnedFd},
};

const WORD: usize = size_of::<u64>();

/// A new memory file, whose descriptor is the map's.
pub(crate) fn file(len: usize) -> io::Result<OwnedFd> {
    // SAFETY: the name is a C string.
    let fd = unsafe { libc::memfd_create(c"bpf-map".as_ptr(), libc::MFD_CLOEXEC) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a fresh descriptor that nothing else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    let len = libc::off_t::try_from(len).map_err(io::Error::other)?;
    // SAFETY: the call takes no memory.
    let set = unsafe { libc::ftruncate(fd.as_raw_fd(), len) };
    if set < 0 { Err(io::Error::last_os_error()) } else { Ok(fd) }
}

/// A whole file mapped shared, for as long as this lives.
#[derive(Debug)]
pub(crate) struct Shared {
    at: NonNull<u8>,
    len: usize,
}

// SAFETY: the mapping belongs to no thread, and every access through it is atomic.
unsafe impl Send for Shared {}
// SAFETY: as above.
unsafe impl Sync for Shared {}

impl Shared {
    pub(crate) fn of(fd: &OwnedFd, len: usize) -> io::Result<Self> {
        // SAFETY: a new mapping, at an address of the kernel's choice.
        let at = unsafe { libc::mmap(ptr::null_mut(), len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, fd.as_raw_fd(), 0) };
        if at == libc::MAP_FAILED {
            return Err(io::Error::last_os_error());
        }
        let at = NonNull::new(at.cast()).ok_or_else(|| io::Error::other("a mapping at null"))?;
        Ok(Self { at, len })
    }
    pub(crate) const fn as_ptr(&self) -> *mut u8 {
        self.at.as_ptr()
    }
    fn byte(&self, at: usize) -> &AtomicU8 {
        assert!(at < self.len, "byte {at} of a map of {} bytes", self.len);
        // SAFETY: in the mapping, as just checked; every access to it is atomic.
        unsafe { AtomicU8::from_ptr(self.as_ptr().wrapping_add(at)) }
    }
    /// The word at `at`, a multiple of eight.
    fn word(&self, at: usize) -> &AtomicU64 {
        assert!(at.is_multiple_of(WORD) && at + WORD <= self.len, "word at {at} of a map of {} bytes", self.len);
        let word = self.as_ptr().wrapping_add(at).cast();
        // SAFETY: in the mapping and aligned, as just checked; every access to it is atomic.
        unsafe { AtomicU64::from_ptr(word) }
    }
    /// Copies out `to.len()` bytes from `at`, a word at a time where it can.
    pub(crate) fn read(&self, at: usize, to: &mut [u8]) {
        let mut done = 0;
        while done < to.len() {
            let (from, left) = (at + done, to.len() - done);
            if from.is_multiple_of(WORD) && left >= WORD {
                to[done..done + WORD].copy_from_slice(&self.word(from).load(Ordering::Relaxed).to_ne_bytes());
                done += WORD;
            } else {
                to[done] = self.byte(from).load(Ordering::Relaxed);
                done += 1;
            }
        }
    }
    /// Copies in `bytes` at `at`, a word at a time where it can.
    pub(crate) fn write(&self, at: usize, bytes: &[u8]) {
        let mut done = 0;
        while done < bytes.len() {
            let to = at + done;
            if to.is_multiple_of(WORD)
                && let Some(word) = bytes[done..].first_chunk()
            {
                self.word(to).store(u64::from_ne_bytes(*word), Ordering::Relaxed);
                done += WORD;
            } else {
                self.byte(to).store(bytes[done], Ordering::Relaxed);
                done += 1;
            }
        }
    }
    /// Adds `n` to the word at `at`, wrapping.
    pub(crate) fn add(&self, at: usize, n: u64) {
        self.word(at).fetch_add(n, Ordering::SeqCst);
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: the mapping `of` made, which nothing reaches once this goes.
        let gone = unsafe { libc::munmap(self.as_ptr().cast(), self.len) };
        debug_assert_eq!(gone, 0, "a whole mapping unmaps");
    }
}
