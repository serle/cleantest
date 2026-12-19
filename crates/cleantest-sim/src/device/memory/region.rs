//! The bytes of one device memory: a memory file mapped twice, once at the address the program
//! is handed and once for the world's handles, which reach it after the program's side is
//! retired. Under Miri, which has no second mapping, one allocation of the world's own.

#[cfg(miri)]
use core::alloc::Layout;
use core::ptr::NonNull;
#[cfg(miri)]
use std::alloc::{alloc_zeroed, dealloc};
#[cfg(not(miri))]
use std::{
    ffi::CString,
    format,
    os::fd::{AsFd as _, OwnedFd},
};
use std::{io, os::fd::BorrowedFd};

#[cfg(not(miri))]
use cleantest_process::kernel as raw;

/// A run of whole pages the world owns, with the program's view and the engine's.
pub(crate) struct Pages {
    program: NonNull<u8>,
    engine: NonNull<u8>,
    len: usize,
    /// The memory file, which a dma-buf export maps.
    #[cfg(not(miri))]
    fd: OwnedFd,
}

// SAFETY: `Pages` owns its mappings (or its allocation): the pointers are addresses of memory no
// other value frees, and every access through them is atomic, made under the world's memory lock.
unsafe impl Send for Pages {}
// SAFETY: as for `Send`: nothing is reached through a shared `Pages` but atomics.
unsafe impl Sync for Pages {}

impl Pages {
    /// Maps `len` bytes, a whole number of pages; the program's view has no access when
    /// `device_only`.
    #[cfg(not(miri))]
    pub(crate) fn map(name: &str, len: usize, device_only: bool) -> io::Result<Self> {
        // A NUL would end the label early: the name is the scenario's, so it is replaced.
        let label = CString::new(format!("cleantest device memory {}", name.replace('\0', "?"))).expect("a label with no NUL");
        let fd = raw::memfd_create(&label, libc::MFD_CLOEXEC)?;
        raw::ftruncate(fd.as_fd(), len as u64)?;
        Self::over(fd, len, device_only)
    }

    /// Maps the `len` bytes of the memory file `fd`, which another world may have mapped too.
    #[cfg(not(miri))]
    pub(crate) fn over(fd: OwnedFd, len: usize, device_only: bool) -> io::Result<Self> {
        let prot = if device_only { libc::PROT_NONE } else { libc::PROT_READ | libc::PROT_WRITE };
        let rw = libc::PROT_READ | libc::PROT_WRITE;
        // SAFETY: no `MAP_FIXED`: the kernel picks an address no Rust value owns.
        let program = unsafe { raw::mmap(0, len, prot, libc::MAP_SHARED, Some(fd.as_fd()), 0)? };
        // SAFETY: as above.
        let engine = match unsafe { raw::mmap(0, len, rw, libc::MAP_SHARED, Some(fd.as_fd()), 0) } {
            Ok(p) => p,
            Err(e) => {
                // SAFETY: `program` is the mapping just made, which nothing else holds.
                let _ = unsafe { raw::munmap(program.as_ptr(), len) };
                return Err(e);
            }
        };
        Ok(Self { program, engine, len, fd })
    }

    /// One zeroed allocation, both views: Miri has no memory file.
    #[cfg(miri)]
    pub(crate) fn map(_name: &str, len: usize, _device_only: bool) -> io::Result<Self> {
        let layout = Layout::from_size_align(len, 4096).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        // SAFETY: `layout` has a non-zero size: `len` is at least a page.
        let at = unsafe { alloc_zeroed(layout) };
        let at = NonNull::new(at).ok_or_else(|| io::Error::from(io::ErrorKind::OutOfMemory))?;
        Ok(Self { program: at, engine: at, len })
    }

    /// The memory file; `None` under Miri, which has none.
    pub(crate) fn fd(&self) -> Option<BorrowedFd<'_>> {
        #[cfg(not(miri))]
        {
            Some(self.fd.as_fd())
        }
        #[cfg(miri)]
        {
            None
        }
    }

    pub(crate) const fn program(&self) -> NonNull<u8> {
        self.program
    }

    pub(crate) const fn engine(&self) -> NonNull<u8> {
        self.engine
    }

    pub(crate) const fn len(&self) -> usize {
        self.len
    }

    /// Takes the program's access away: a later touch faults, and the world names it.
    pub(crate) fn retire(&self) {
        #[cfg(not(miri))]
        {
            // SAFETY: the program's view is this value's mapping, and no Rust reference points
            // into it: the world reaches the bytes through the engine's view only.
            let taken = unsafe { raw::mprotect(self.program.as_ptr(), self.len, libc::PROT_NONE) };
            // The range is this value's own page-aligned mapping: the kernel has no reason to
            // refuse.
            taken.expect("mprotect of the world's own mapping");
        }
    }
}

impl Drop for Pages {
    fn drop(&mut self) {
        #[cfg(not(miri))]
        {
            // SAFETY: both views are this value's mappings; the last handle is gone, so nothing
            // reaches them through the world, and the program's view was retired.
            let _ = unsafe { raw::munmap(self.program.as_ptr(), self.len) };
            // SAFETY: as above.
            let _ = unsafe { raw::munmap(self.engine.as_ptr(), self.len) };
        }
        #[cfg(miri)]
        {
            let layout = Layout::from_size_align(self.len, 4096).expect("the layout it was allocated with");
            // SAFETY: the allocation `map` made with this layout, freed once.
            unsafe { dealloc(self.engine.as_ptr(), layout) };
        }
    }
}
