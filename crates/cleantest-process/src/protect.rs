//! Memory only some threads may touch: protection keys (`pkeys(7)`), where the CPU has them.
//!
//! Each page carries a key, and each thread a register that says which keys it may use. Changing
//! the register is one instruction and no system call, so a thread can open every key for the
//! length of one call and close them again.
//!
//! ```text
//!   pages of the board ── key 3        thread A: 3 open    reads them
//!                                      thread B: 3 closed  SIGSEGV, SEGV_PKUERR, the address
//! ```
//!
//! A thread made by `clone` starts with its maker's register; a program's first thread with every
//! key but 0 closed. Pages carry key 0, open to all, until one is put on them.

#[cfg(target_arch = "x86_64")]
use core::arch::asm;
use core::{
    ffi::c_int,
    sync::atomic::{AtomicU32, Ordering},
};
use std::io;

/// The `si_code` of a fault on a page whose key the thread has closed.
pub const SEGV_PKUERR: c_int = 4;

/// The register's bits of every key this process has asked the kernel for: two for each key, one
/// that denies every access and one that denies writes. A key is never given back to the kernel,
/// since a thread's register may still have it open.
static OURS: AtomicU32 = AtomicU32::new(0);

/// The bits of those that no [`Key`] stands for now.
static FREE: AtomicU32 = AtomicU32::new(0);

/// A key no other holder has, free for another when dropped.
#[derive(Debug)]
pub struct Key(u32);

impl Key {
    /// Returns a key, open to the calling thread; `None` where the CPU or the kernel has none, or
    /// all 15 are taken.
    pub fn allocate() -> Option<Self> {
        let key = Self::reused().or_else(Self::new)?;
        set(key.bits(), 0);
        Some(key)
    }
    fn reused() -> Option<Self> {
        let lowest = |free: u32| (free != 0).then(|| free.trailing_zeros() / 2);
        let taken = FREE.try_update(Ordering::AcqRel, Ordering::Acquire, |free| lowest(free).map(|k| free & !(0b11 << (2 * k))));
        taken.ok().and_then(lowest).map(Self)
    }
    #[cfg(target_arch = "x86_64")]
    fn new() -> Option<Self> {
        // SAFETY: allocates a key; two integer arguments.
        let key = unsafe { libc::syscall(libc::SYS_pkey_alloc, 0, 0) };
        let key = Self(u32::try_from(key).ok().filter(|k| *k > 0)?);
        OURS.fetch_or(key.bits(), Ordering::Release);
        Some(key)
    }
    /// The register this module changes is x86-64's.
    #[cfg(not(target_arch = "x86_64"))]
    const fn new() -> Option<Self> {
        None
    }
    /// The register's two bits for the key.
    pub const fn bits(&self) -> u32 {
        0b11 << (2 * self.0)
    }
    /// Puts the key on the pages of `[at, at + len)`, whose protection is `prot`.
    ///
    /// # Errors
    ///
    /// The error of `pkey_mprotect(2)`.
    ///
    /// # Safety
    ///
    /// The run is mapped, with protection `prot`, and every thread that uses it from now on has
    /// the key open.
    pub unsafe fn cover(&self, at: usize, len: usize, prot: c_int) -> io::Result<()> {
        // SAFETY: the caller's contract.
        unsafe { put(self.0, at, len, prot) }
    }
}

impl Drop for Key {
    fn drop(&mut self) {
        FREE.fetch_or(self.bits(), Ordering::Release);
    }
}

/// Takes any key off the pages of `[at, at + len)`, whose protection is `prot`: every thread may
/// use them.
///
/// # Errors
///
/// The error of `pkey_mprotect(2)`.
///
/// # Safety
///
/// The run is mapped, with protection `prot`.
pub unsafe fn uncover(at: usize, len: usize, prot: c_int) -> io::Result<()> {
    // SAFETY: the caller's contract; key 0 is open to every thread.
    unsafe { put(0, at, len, prot) }
}

/// # Safety
///
/// As [`Key::cover`].
unsafe fn put(key: u32, at: usize, len: usize, prot: c_int) -> io::Result<()> {
    // SAFETY: the caller's contract: the pages keep the protection they have.
    let done = unsafe { libc::syscall(libc::SYS_pkey_mprotect, at, len, prot, key) };
    if done == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Whether any key was ever allocated here: all that a program that uses none asks.
pub fn in_use() -> bool {
    OURS.load(Ordering::Acquire) != 0
}

/// Opens every key allocated here to the calling thread. Nothing when there is none.
pub fn open_all() {
    open(u32::MAX);
}

/// Opens the keys whose [`bits`](Key::bits) are in `keys` to the calling thread, and closes every
/// other allocated here. Nothing when there is none.
pub fn open(keys: u32) {
    let ours = OURS.load(Ordering::Acquire);
    if ours != 0 {
        set(ours, ours & !keys);
    }
}

/// Makes the register's bits under `mask` those of `to`.
#[cfg(target_arch = "x86_64")]
fn set(mask: u32, to: u32) {
    let before: u32;
    // SAFETY: a key was allocated, so the CPU and the kernel have the register; reading it
    // touches no memory.
    unsafe {
        asm!("rdpkru", in("ecx") 0, out("eax") before, out("edx") _, options(nomem, nostack, preserves_flags));
    }
    let after = (before & !mask) | to;
    if after != before {
        // SAFETY: as above. Not `nomem`: no access moves across the change.
        unsafe {
            asm!("wrpkru", in("eax") after, in("ecx") 0, in("edx") 0, options(nostack, preserves_flags));
        }
    }
}

/// No key is ever allocated on another CPU.
#[cfg(not(target_arch = "x86_64"))]
fn set(_mask: u32, _to: u32) {}

#[cfg(test)]
mod tests {
    use std::{io, os::fd::AsRawFd as _};

    use super::{Key, in_use, open, open_all};
    use crate::kernel::{mmap, munmap, pipe};

    #[test]
    #[cfg_attr(miri, ignore = "protection keys are the CPU's")]
    fn a_thread_reads_a_covered_page_while_the_key_is_open() {
        let Some(key) = Key::allocate() else { return };
        assert!(in_use());
        // SAFETY: no `MAP_FIXED`: the kernel picks the address.
        let page = unsafe { mmap(0, 4096, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_PRIVATE | libc::MAP_ANONYMOUS, None, 0) };
        let page = page.expect("mapped");
        // SAFETY: the page is this test's alone, and it opens the key before each use.
        unsafe { key.cover(page.addr().get(), 4096, libc::PROT_READ | libc::PROT_WRITE) }.expect("covered");
        open(key.bits());
        // SAFETY: the page is mapped and this test's alone.
        unsafe { page.write(48) };
        open(0);
        // A system call reads through the caller's register, and says so with an error.
        let (_read, write) = pipe().expect("a pipe");
        // SAFETY: the bytes are mapped; the kernel refuses to read them, or copies one.
        let refused = unsafe { libc::write(write.as_raw_fd(), page.as_ptr().cast(), 1) };
        assert_eq!((refused, io::Error::last_os_error().raw_os_error()), (-1, Some(libc::EFAULT)));
        open_all();
        // SAFETY: as above.
        assert_eq!(unsafe { page.read() }, 48);
        // SAFETY: the page is this test's, unmapped once.
        unsafe { munmap(page.as_ptr(), 4096) }.expect("unmapped");
    }
}
