//! A block every participant of a world maps from one file in the world's directory (the clock
//! block, the host block): made by the test process at the world's build, joined by a child
//! through `CLEANTEST_WORLD`, and seen in every process as one `&T`.

use core::{
    ffi::CStr,
    mem::{MaybeUninit, align_of, size_of},
    ops::Deref,
    ptr::NonNull,
};
use std::{
    fs::{File, OpenOptions},
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd},
    path::Path,
};

use crate::kernel as raw;

/// A `T` in a `MAP_SHARED` mapping of a file, unmapped when dropped.
pub struct MappedBlock<T> {
    at: NonNull<T>,
}

// SAFETY: a `Mapped<T>` gives out only `&T`, and `T` is touched only through atomics and
// process-shared primitives (the `# Safety` of `create` and `join`), which any thread may use.
unsafe impl<T: Sync> Send for MappedBlock<T> {}
// SAFETY: as above.
unsafe impl<T: Sync> Sync for MappedBlock<T> {}

impl<T> MappedBlock<T> {
    /// Creates the file `path` (it must not exist), maps it, and writes `init` into it before any
    /// other process can have mapped it.
    ///
    /// # Safety
    ///
    /// `T` is `#[repr(C)]`, valid for every bit pattern another process may leave in the file, and
    /// touched only through atomics and process-shared primitives once created, so a write from
    /// another process is never a data race on a plain field.
    ///
    /// # Errors
    ///
    /// When the file exists or cannot be created, sized or mapped.
    pub unsafe fn create(path: &Path, init: T) -> io::Result<Self> {
        let f = OpenOptions::new().read(true).write(true).create_new(true).open(path)?;
        f.set_len(size_of::<T>() as u64)?;
        let at = map::<T>(f.as_fd())?;
        // SAFETY: the mapping is `size_of::<T>()` bytes, aligned for `T` (`map` checked both),
        // writable, and new: no reference into it exists yet.
        unsafe { at.as_ptr().write(init) };
        Ok(Self { at })
    }
    /// Creates the file `path` (it must not exist), zero-filled, and maps it: for a block too large
    /// to build on the stack, valid all zero, set up afterwards through its atomics.
    ///
    /// # Safety
    ///
    /// As [`MappedBlock::create`]'s, and an all-zero `T` is valid.
    ///
    /// # Errors
    ///
    /// When the file exists or cannot be created, sized or mapped.
    pub unsafe fn create_zeroed(path: &Path) -> io::Result<Self> {
        let f = OpenOptions::new().read(true).write(true).create_new(true).open(path)?;
        f.set_len(size_of::<T>() as u64)?;
        Ok(Self { at: map::<T>(f.as_fd())? })
    }
    /// Creates an anonymous shared file (a memfd, close-on-exec), zero-filled, and maps it: for a
    /// block too large to build on the stack, valid all zero, shared with a process the returned
    /// file is handed to.
    ///
    /// # Safety
    ///
    /// As [`MappedBlock::create_zeroed`]'s.
    ///
    /// # Errors
    ///
    /// When the memfd cannot be made, sized or mapped.
    pub unsafe fn create_zeroed_anon(name: &CStr) -> io::Result<(Self, File)> {
        let f = File::from(raw::memfd_create(name, libc::MFD_CLOEXEC)?);
        f.set_len(size_of::<T>() as u64)?;
        Ok((Self { at: map::<T>(f.as_fd())? }, f))
    }
    /// Maps the existing file `path`, written by the world's `create`.
    ///
    /// # Safety
    ///
    /// As [`MappedBlock::create`]'s: `T` is valid for every bit pattern and touched only through
    /// atomics and process-shared primitives. The caller checks the block's magic and layout
    /// version before trusting anything else in it.
    ///
    /// # Errors
    ///
    /// When the file is missing or shorter than a `T` (`EINVAL`), or cannot be mapped.
    pub unsafe fn join(path: &Path) -> io::Result<Self> {
        let f = OpenOptions::new().read(true).write(true).open(path)?;
        // SAFETY: the caller's contract, passed on.
        unsafe { Self::join_fd(f.as_fd()) }
    }
    /// Maps the open file `fd`, written by the world's `create` or `create_zeroed_anon`.
    ///
    /// # Safety
    ///
    /// As [`MappedBlock::join`]'s.
    ///
    /// # Errors
    ///
    /// When the file is shorter than a `T` (`EINVAL`), or cannot be mapped.
    pub unsafe fn join_fd(fd: BorrowedFd<'_>) -> io::Result<Self> {
        if file_len(fd)? < size_of::<T>() as u64 {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        Ok(Self { at: map::<T>(fd)? })
    }
}

impl<T> Deref for MappedBlock<T> {
    type Target = T;
    fn deref(&self) -> &T {
        // SAFETY: `at` is a live `MAP_SHARED` mapping of at least `size_of::<T>()` bytes, aligned
        // for `T` (`map` checked both), holding a valid `T` (`create` wrote one; `join`'s caller
        // vouches for any bits), unmapped only when `self` drops; `T` is touched only through
        // atomics and process-shared primitives, so this shared reference never aliases a plain
        // write.
        unsafe { self.at.as_ref() }
    }
}

impl<T> Drop for MappedBlock<T> {
    fn drop(&mut self) {
        // SAFETY: the mapping `map` made for this value, unmapped once here, after every `&T` it
        // gave out (each borrows `self`). An `Err` can only name a bad range, which `map` rules
        // out, and `drop` has no caller to report to.
        let _ = unsafe { raw::munmap(self.at.as_ptr().cast(), size_of::<T>()) };
    }
}

/// Returns the length of the file `fd` (`fstat(2)`).
fn file_len(fd: BorrowedFd<'_>) -> io::Result<u64> {
    let mut st = MaybeUninit::<libc::stat>::uninit();
    // SAFETY: `st` is a writable `stat`; `fd` is open for the call.
    if unsafe { libc::fstat(fd.as_raw_fd(), st.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `fstat` succeeded, so it filled `st`.
    let st = unsafe { st.assume_init() };
    u64::try_from(st.st_size).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))
}

/// Maps `fd`'s first `size_of::<T>()` bytes shared, checking the address is aligned for `T`.
fn map<T>(fd: BorrowedFd<'_>) -> io::Result<NonNull<T>> {
    let len = size_of::<T>();
    // SAFETY: no `MAP_FIXED`: the kernel picks the address.
    let p = unsafe { raw::mmap(0, len, libc::PROT_READ | libc::PROT_WRITE, libc::MAP_SHARED, Some(fd), 0) }?;
    if p.as_ptr().addr() % align_of::<T>() != 0 {
        // SAFETY: the mapping just made, never referenced.
        let _ = unsafe { raw::munmap(p.as_ptr(), len) };
        return Err(io::Error::from_raw_os_error(libc::EINVAL));
    }
    Ok(p.cast())
}
