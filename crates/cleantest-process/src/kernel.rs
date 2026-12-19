//! The real system calls the test world makes, each through worldports-host's [`Linux`]: the
//! calls whose effect is on the caller's own memory, descriptors or threads, which a test world
//! passes to the kernel, and the calls its own machinery (the shared blocks, the children, the
//! wait table) makes.
//!
//! Each function takes the integers and raw pointers the test world's code holds and converts
//! them to `Linux`'s typed arguments, so the conversions sit in one place. The few calls `Linux`
//! has no method for (a process group's `kill`, `ppoll` of raw `pollfd`s, the page size) are
//! made here with libc.

use core::{
    cmp::Ordering,
    ffi::{CStr, c_int, c_void},
    num::NonZeroUsize,
    ops::Range,
    ptr::{self, NonNull},
    sync::atomic::AtomicU32,
    time::Duration,
};
use std::{
    format, fs, io,
    os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd},
    path::{Path, PathBuf},
    vec::Vec,
};

use worldports::{
    CloneVm, DirEntry, ExitStatus, FallocateFlags, FileHandle, FileKind, FileTimes, FlockOp, MapFlags, MemfdFlags, Metadata, MsyncFlags, NetAddr, OfdLock, PageScan, PageScanReport, Pid, Prot,
    Pthread, Signal, SocketDomain, SocketKind, StatFs, Statx, StatxMask, ThreadStack, Vma, WaitEnd, XattrFlags,
};
pub use worldports_host::{Fcntl, OfdCommand};
use worldports_host::{Kernel, Linux};

/// The `EINVAL` of a zero length or a null address, which `Linux`'s typed arguments cannot hold.
fn einval() -> io::Error {
    io::Error::from_raw_os_error(libc::EINVAL)
}

/// `len` as `Linux`'s `NonZeroUsize`: `EINVAL` for 0, as the kernel answers.
fn nonzero(len: usize) -> io::Result<NonZeroUsize> {
    NonZeroUsize::new(len).ok_or_else(einval)
}

/// `ptr` as `Linux`'s `NonNull`: `EINVAL` for null (no run the test world owns starts there).
fn non_null(ptr: *mut u8) -> io::Result<NonNull<u8>> {
    NonNull::new(ptr).ok_or_else(einval)
}

/// A PID from the kernel (a real one), as the contract's `Pid`.
fn pid(raw: c_int) -> io::Result<Pid> {
    Pid::from_raw(raw).ok_or_else(|| io::Error::from_raw_os_error(libc::ESRCH))
}

/// `mmap(2)`.
///
/// # Safety
///
/// When `flags` holds `MAP_FIXED`, `[addr, addr + len)` is a run the caller owns, and no Rust
/// reference points into it: the new mapping replaces whatever was there. Without `MAP_FIXED` the
/// kernel picks the address or refuses (`MAP_FIXED_NOREPLACE`), and any input is sound.
pub unsafe fn mmap(addr: usize, len: usize, prot: c_int, flags: c_int, fd: Option<BorrowedFd<'_>>, offset: u64) -> io::Result<NonNull<u8>> {
    let at = NonNull::new(ptr::without_provenance_mut::<u8>(addr));
    // SAFETY: the caller's contract (this fn's `# Safety`), which is `Kernel::mmap`'s.
    unsafe { Linux.mmap(at, nonzero(len)?, Prot::from_bits_retain(prot), MapFlags::from_bits_retain(flags), fd, offset) }
}

/// `munmap(2)` of `[ptr, ptr + len)`.
///
/// # Safety
///
/// `[ptr, ptr + len)` lies in a run of pages the caller owns, and no Rust reference points into it.
pub unsafe fn munmap(ptr: *mut u8, len: usize) -> io::Result<()> {
    // SAFETY: the range is the caller's (this fn's `# Safety`), given up here.
    unsafe { Linux.munmap(non_null(ptr)?, nonzero(len)?) }
}

/// `mprotect(2)`.
///
/// # Safety
///
/// As [`munmap`]: the run is the caller's, and no Rust reference points into it.
pub unsafe fn mprotect(ptr: *mut u8, len: usize, prot: c_int) -> io::Result<()> {
    // SAFETY: the caller's contract, which is `Kernel::mprotect`'s.
    unsafe { Linux.mprotect(non_null(ptr)?, len, Prot::from_bits_retain(prot)) }
}

/// `msync(2)`.
pub fn msync(ptr: *mut u8, len: usize, flags: c_int) -> io::Result<()> {
    Linux.msync(non_null(ptr)?, len, MsyncFlags::from_bits_retain(flags))
}

/// `mseal(2)`.
pub fn mseal(ptr: *mut u8, len: usize) -> io::Result<()> {
    Linux.mseal(non_null(ptr)?, len)
}

/// `madvise(2)`.
///
/// # Safety
///
/// As [`munmap`]: the run is the caller's, and no Rust reference points into it, so an advice that
/// drops pages invalidates no value Rust relies on.
pub unsafe fn madvise(ptr: *mut u8, len: usize, advice: c_int) -> io::Result<()> {
    // SAFETY: the caller's contract, which is `Kernel::madvise`'s.
    unsafe { Linux.madvise(non_null(ptr)?, len, advice) }
}

/// `process_madvise(2)` of `ranges` of the process `pidfd` names.
///
/// # Safety
///
/// When `advice` discards contents and `pidfd` names this process, no Rust reference points into
/// `ranges` and no memory Rust manages lies in them (`Os::process_madvise_discard`'s contract).
pub unsafe fn process_madvise(pidfd: BorrowedFd<'_>, ranges: &[(usize, usize)], advice: c_int) -> io::Result<usize> {
    // SAFETY: the caller's contract, which is `Kernel::process_madvise`'s.
    unsafe { Linux.process_madvise(pidfd, ranges, advice) }
}

/// `mincore(2)`: which pages of `[ptr, ptr + len)` are resident, one byte per page into `out`. It
/// reads page tables only, so any range is sound; one that is not mapped is the kernel's `ENOMEM`.
pub fn mincore(ptr: *mut u8, len: usize, out: &mut [u8]) -> io::Result<()> {
    Linux.mincore(non_null(ptr)?, len, out)
}

/// `ioctl(PAGEMAP_SCAN)` of `range` (offsets from `base`) of this process's page tables.
pub fn pagemap_scan(base: usize, range: Range<usize>, scan: &PageScan) -> io::Result<PageScanReport> {
    Linux.pagemap_scan(base, range, scan)
}

/// `PROCMAP_QUERY` on `/proc/self/maps`: the area `address` lies in.
///
/// # Errors
///
/// As the open of `/proc/self/maps`.
pub fn procmap_query(address: usize) -> io::Result<Option<Vma>> {
    Linux.procmap_query(address)
}

/// What a word is to the kernel's `futex(2)`: waits and wakes on one meet.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FutexKey {
    /// A word of this process's own memory, by its address.
    Private(usize),
    /// A word of a shared mapping, by its place in the object mapped: the same through every
    /// mapping of it.
    Shared {
        /// The device the object is on.
        device: (u32, u32),
        /// Its inode there.
        inode: u64,
        /// The word's place in it.
        offset: u64,
    },
}

impl FutexKey {
    /// The key of the word at `address`, as its memory is mapped now. Memory the kernel tells
    /// nothing of is the process's own.
    #[must_use]
    pub fn of(address: usize) -> Self {
        if cfg!(miri) {
            return Self::Private(address);
        }
        match procmap::at(address) {
            Some(area) if area.vma_flags & procmap::SHARED != 0 && area.inode != 0 => Self::Shared {
                device: (area.dev_major, area.dev_minor),
                inode: area.inode,
                offset: area.vma_offset + (address as u64 - area.vma_start),
            },
            _ => Self::Private(address),
        }
    }
}

/// `PROCMAP_QUERY`, for the device number `Linux::procmap_query` does not tell: two file systems
/// may each have an inode of one number.
mod procmap {
    use std::{fs::File, os::fd::AsRawFd as _};

    /// `_IOWR('f', 17, struct procmap_query)`.
    const QUERY: libc::Ioctl = 0xC068_6611;
    /// `PROCMAP_QUERY_VMA_SHARED`.
    pub(super) const SHARED: u64 = 1 << 3;

    /// `struct procmap_query`.
    #[repr(C)]
    #[derive(Default)]
    pub(super) struct Query {
        size: u64,
        query_flags: u64,
        query_addr: u64,
        pub(super) vma_start: u64,
        vma_end: u64,
        pub(super) vma_flags: u64,
        vma_page_size: u64,
        pub(super) vma_offset: u64,
        pub(super) inode: u64,
        pub(super) dev_major: u32,
        pub(super) dev_minor: u32,
        vma_name_size: u32,
        build_id_size: u32,
        vma_name_addr: u64,
        build_id_addr: u64,
    }

    const _: () = assert!(size_of::<Query>() == 104);

    /// The area `address` lies in; `None` where nothing is mapped, or the kernel does not say.
    pub(super) fn at(address: usize) -> Option<Query> {
        // Opened for each call: a descriptor kept across a `fork` would answer for the parent.
        let maps = File::open("/proc/self/maps").ok()?;
        let mut area = Query {
            size: size_of::<Query>() as u64,
            query_addr: address as u64,
            ..Query::default()
        };
        // SAFETY: the file answers this request by reading and writing `area`, whose size is set;
        // with no name or build id asked for it writes nothing past it.
        let code = unsafe { libc::ioctl(maps.as_raw_fd(), QUERY, &raw mut area) };
        (code == 0).then_some(area)
    }
}

/// `memfd_create(2)`.
pub fn memfd_create(name: &CStr, flags: u32) -> io::Result<OwnedFd> {
    Linux.memfd_create(name, MemfdFlags::from_bits_retain(flags))
}

/// `memfd_secret(2)`, close-on-exec.
pub fn memfd_secret() -> io::Result<OwnedFd> {
    Linux.memfd_secret()
}

/// `utimensat(2)` of the descriptor (`futimens`).
pub fn set_times(fd: BorrowedFd<'_>, times: FileTimes) -> io::Result<()> {
    Linux.utimensat(fd, times)
}

/// `ftruncate(2)`.
pub fn ftruncate(fd: BorrowedFd<'_>, len: u64) -> io::Result<()> {
    Linux.ftruncate(fd, len)
}

/// `fcntl(2)` of one of the integer-argument commands.
pub fn fcntl(fd: BorrowedFd<'_>, command: Fcntl) -> io::Result<c_int> {
    Linux.fcntl(fd, command)
}

/// `dup(2)`.
pub fn dup(fd: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    Linux.dup(fd)
}

/// `fcntl(2)` `F_DUPFD_CLOEXEC`.
pub fn dup_cloexec(fd: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    Linux.dup_cloexec(fd)
}

/// `kcmp(2)` `KCMP_FILE` of two descriptors of this process.
pub fn kcmp_file(a: BorrowedFd<'_>, b: BorrowedFd<'_>) -> io::Result<Ordering> {
    Linux.kcmp_file(a, b)
}

/// `fcntl(2)` `F_DUPFD_CLOEXEC` to the lowest free number at or above `floor`.
pub fn dup_cloexec_from(fd: BorrowedFd<'_>, floor: RawFd) -> io::Result<OwnedFd> {
    Linux.dup_cloexec_from(fd, floor)
}

/// `kcmp(2)` `KCMP_FILE` of a descriptor of this process and a number it may have closed.
pub fn kcmp_file_number(a: BorrowedFd<'_>, b: RawFd) -> io::Result<Ordering> {
    Linux.kcmp_file_number(a, b)
}

/// `pipe2(2)` with `O_CLOEXEC`: the read end, then the write end.
pub fn pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    Linux.pipe2()
}

/// `write(2)` of `bytes` to `fd`: how many it took.
pub fn write(fd: BorrowedFd<'_>, bytes: &[u8]) -> io::Result<usize> {
    Linux.write(fd, bytes)
}

/// `openat(2)` of `path` under `dir` (`None`: the working directory).
pub fn openat(dir: Option<BorrowedFd<'_>>, path: &Path, flags: c_int, mode: u32) -> io::Result<OwnedFd> {
    Linux.openat(dir, path, flags, mode)
}

/// `readlinkat(2)` of `path` under `dir` (`None`: the working directory).
pub fn readlinkat(dir: Option<BorrowedFd<'_>>, path: &Path) -> io::Result<PathBuf> {
    Linux.readlinkat(dir, path)
}

/// The base page size, `sysconf(_SC_PAGESIZE)`.
pub fn page_size() -> usize {
    // SAFETY: `sysconf` reads a value of the running kernel; it takes no pointer and has no
    // precondition.
    let n = unsafe { libc::sysconf(libc::_SC_PAGESIZE) };
    usize::try_from(n).unwrap_or(4096)
}

/// `close(2)`, its answer seen.
pub fn close(fd: OwnedFd) -> io::Result<()> {
    Linux.close(fd)
}

/// `getpid(2)`.
pub fn getpid() -> c_int {
    Linux.getpid().as_raw()
}

/// `getppid(2)`: an isolated test's child and a run process check their parent.
pub fn getppid() -> c_int {
    Linux.getppid().as_raw()
}

/// `gettid(2)`.
pub fn gettid() -> c_int {
    Linux.gettid().as_raw()
}

/// `pidfd_open(2)` of a real PID.
pub fn pidfd_open(raw: c_int) -> io::Result<OwnedFd> {
    Linux.pidfd_open(pid(raw)?)
}

/// `kill(2)` of a real PID.
pub fn kill(raw: c_int, signal: Signal) -> io::Result<()> {
    Linux.kill(pid(raw)?, signal)
}

/// `kill(2)` of the process group `group` leads: the test's own machinery ending a child's group,
/// which no world call does (a `Pid` names one process).
///
/// # Errors
///
/// `EINVAL` for a group below 2, refused before the call: `kill(0)` signals the caller's own
/// group and `kill(-1)` every process the user may signal, and neither is a child's group.
#[cfg(feature = "sites")]
pub fn kill_group(group: c_int, signal: Signal) -> io::Result<()> {
    if group < 2 {
        return Err(einval());
    }
    // SAFETY: no pointer argument.
    let r = unsafe { libc::kill(-group, signal.raw()) };
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// `pthread_self(3)`.
pub fn pthread_self() -> Pthread {
    Linux.pthread_self()
}

/// `pthread_getattr_np(3)` of the calling thread: its stack.
pub fn thread_stack() -> io::Result<ThreadStack> {
    Linux.pthread_getattr_np()
}

/// `clone(2)` with `CLONE_VM` of a helper running `body(arg)` on the stack whose top is `top`.
///
/// # Safety
///
/// `Os::clone_vm`'s contract: the stack is the helper's alone until it is waited for, and `body`
/// is sound to run on `arg` sharing the caller's memory.
pub unsafe fn clone_vm(body: extern "C" fn(*mut c_void) -> c_int, top: *mut u8, arg: *mut c_void, flags: CloneVm) -> io::Result<Pid> {
    // SAFETY: the caller's contract, which is `Kernel::clone_vm`'s.
    unsafe { Linux.clone_vm(body, non_null(top)?, arg, flags) }
}

/// `wait4(2)` with `__WALL` of a `clone_vm` helper, as a look: `None` while it runs.
pub fn wait4(pid: Pid) -> io::Result<Option<ExitStatus>> {
    Linux.wait4(pid)
}

/// `socketpair(2)` of `AF_UNIX` sockets of `kind`, non-blocking and close-on-exec.
pub fn socketpair(kind: SocketKind) -> io::Result<(OwnedFd, OwnedFd)> {
    Linux.socketpair(kind)
}

/// `socket(2)` of `domain` and `kind`, non-blocking and close-on-exec.
pub fn socket(domain: SocketDomain, kind: SocketKind) -> io::Result<OwnedFd> {
    Linux.socket(domain, kind)
}

/// `bind(2)` of `fd` to `addr`.
pub fn bind(fd: BorrowedFd<'_>, addr: &NetAddr) -> io::Result<()> {
    Linux.bind(fd, addr)
}

/// `listen(2)` on `fd`.
pub fn listen(fd: BorrowedFd<'_>, backlog: u32) -> io::Result<()> {
    Linux.listen(fd, backlog)
}

/// `accept4(2)` on `fd`: the connection, non-blocking and close-on-exec, and its peer.
pub fn accept4(fd: BorrowedFd<'_>) -> io::Result<(OwnedFd, NetAddr)> {
    Linux.accept4(fd)
}

/// `connect(2)` of `fd` to `addr`.
pub fn connect(fd: BorrowedFd<'_>, addr: &NetAddr) -> io::Result<()> {
    Linux.connect(fd, addr)
}

/// Whether a stream socket has bytes to read, without taking them: 1, or 0 at its end.
///
/// # Errors
///
/// As `recv(2)`: `EAGAIN` while nothing has arrived.
pub fn waiting(fd: BorrowedFd<'_>) -> io::Result<usize> {
    let mut one = [0u8; 1];
    // SAFETY: `one` is writable for the one byte the call may write.
    let n = unsafe { libc::recv(fd.as_raw_fd(), one.as_mut_ptr().cast(), one.len(), libc::MSG_PEEK | libc::MSG_DONTWAIT) };
    usize::try_from(n).map_err(|_| io::Error::last_os_error())
}

/// `sendmsg(2)` of `bytes` with `fds` as `SCM_RIGHTS`.
pub fn send_fds(socket: BorrowedFd<'_>, fds: &[BorrowedFd<'_>], bytes: &[u8]) -> io::Result<usize> {
    Linux.send_fds(socket, fds, bytes)
}

/// `recvmsg(2)` of one message with at most `max_fds` descriptors.
pub fn recv_fds(socket: BorrowedFd<'_>, buf: &mut [u8], max_fds: usize) -> io::Result<(usize, Vec<OwnedFd>)> {
    Linux.recv_fds(socket, buf, max_fds)
}

/// `futex(FUTEX_WAIT)` on a shared word, for at most `timeout`: the wait of the test world's own
/// machinery (the ring, the blocks, the wait table), which `Linux` has no method for.
pub fn futex_wait(word: &AtomicU32, expected: u32, timeout: Option<Duration>) -> io::Result<()> {
    let ts = timeout.map(timespec);
    let tp = ts.as_ref().map_or(ptr::null(), ptr::from_ref);
    // SAFETY: `word` is a live `u32` for the call, and `tp` is null or a live `timespec`; the
    // kernel reads the word and sleeps, and writes nothing.
    let r = unsafe { libc::syscall(libc::SYS_futex, word.as_ptr(), libc::FUTEX_WAIT, expected, tp) };
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// `futex(FUTEX_WAKE)` of up to `n` waiters; returns how many were woken.
pub fn futex_wake(word: &AtomicU32, n: u32) -> u32 {
    // SAFETY: the kernel uses the word's address as a key only.
    let r = unsafe { libc::syscall(libc::SYS_futex, word.as_ptr(), libc::FUTEX_WAKE, n.min(i32::MAX.cast_unsigned())) };
    u32::try_from(r).unwrap_or(0)
}

/// `futex(FUTEX_WAIT_BITSET)` on a word, for at most `timeout`, woken only by a wake whose mask
/// shares a bit with `mask` (`u32::MAX` answers every wake): the masked wait of the test world's
/// futex calls off a scheduled run.
pub fn futex_wait_bitset(word: &AtomicU32, expected: u32, mask: u32, timeout: Duration) -> io::Result<()> {
    // FUTEX_WAIT_BITSET takes an absolute time on CLOCK_MONOTONIC.
    let mut now = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // SAFETY: `now` is a live, writable `timespec`.
    let r = unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &raw mut now) };
    if r < 0 {
        return Err(io::Error::last_os_error());
    }
    let step = timespec(timeout);
    let nanos = now.tv_nsec + step.tv_nsec;
    let until = libc::timespec {
        tv_sec: now.tv_sec.saturating_add(step.tv_sec).saturating_add(nanos / 1_000_000_000),
        tv_nsec: nanos % 1_000_000_000,
    };
    // SAFETY: `word` is a live `u32` for the call and `until` a live `timespec`; the kernel reads
    // the word and sleeps, and writes nothing.
    let r = unsafe { libc::syscall(libc::SYS_futex, word.as_ptr(), libc::FUTEX_WAIT_BITSET, expected, &raw const until, ptr::null::<u32>(), mask) };
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// `futex(FUTEX_WAKE_BITSET)` of up to `n` waiters whose mask shares a bit with `mask`; returns
/// how many were woken.
pub fn futex_wake_bitset(word: &AtomicU32, n: u32, mask: u32) -> u32 {
    futex_wake_by_key(word.as_ptr(), n, mask)
}

/// [`futex_wake_bitset`] of the word at address `word`, which need not be mapped any more: then
/// nobody waits on it.
pub fn futex_wake_at(word: usize, n: u32, mask: u32) -> u32 {
    futex_wake_by_key(ptr::without_provenance_mut(word), n, mask)
}

fn futex_wake_by_key(word: *mut u32, n: u32, mask: u32) -> u32 {
    // SAFETY: the kernel uses the word's address as a key only.
    let r = unsafe {
        libc::syscall(
            libc::SYS_futex,
            word,
            libc::FUTEX_WAKE_BITSET,
            n.min(i32::MAX.cast_unsigned()),
            ptr::null::<libc::timespec>(),
            ptr::null::<u32>(),
            mask,
        )
    };
    u32::try_from(r).unwrap_or(0)
}

/// `d` as a `timespec`, a length past its range taken as the longest.
fn timespec(d: Duration) -> libc::timespec {
    libc::timespec {
        tv_sec: libc::time_t::try_from(d.as_secs()).unwrap_or(libc::time_t::MAX),
        tv_nsec: libc::c_long::from(d.subsec_nanos().cast_signed()),
    }
}

/// `ppoll(2)` of `fds`, waiting at most `timeout` (`None`: no limit), with the signal mask as it
/// is: the wait table's and the relay's own polls, of descriptors they hold.
pub fn poll(fds: &mut [libc::pollfd], timeout: Option<Duration>) -> io::Result<usize> {
    let ts = timeout.map(timespec);
    let tp = ts.as_ref().map_or(ptr::null(), ptr::from_ref);
    let n = libc::nfds_t::try_from(fds.len()).map_err(|_| einval())?;
    // SAFETY: `fds` is a live, writable array of `n` `pollfd`s; `tp` is null or a live `timespec`;
    // a null mask leaves the signal mask alone.
    let r = unsafe { libc::ppoll(fds.as_mut_ptr(), n, tp, ptr::null()) };
    usize::try_from(r).map_err(|_| io::Error::last_os_error())
}

/// `epoll_wait(2)` with no wait: the events ready now in poller `epfd`, in the front of `events`.
///
/// # Errors
///
/// As `epoll_wait(2)`.
pub fn epoll_look(epfd: BorrowedFd<'_>, events: &mut [libc::epoll_event]) -> io::Result<usize> {
    let room = c_int::try_from(events.len()).unwrap_or(c_int::MAX);
    // SAFETY: `events` is writable for the `room` events the call may write, and it never waits.
    let n = unsafe { libc::epoll_wait(epfd.as_raw_fd(), events.as_mut_ptr(), room, 0) };
    usize::try_from(n).map_err(|_| io::Error::last_os_error())
}

/// `epoll_ctl(EPOLL_CTL_MOD)` of the descriptor numbered `fd` to `events`, with `told`'s data: what
/// is ready now is told again. Nothing for a number that `epfd` no longer watches.
pub fn epoll_again(epfd: BorrowedFd<'_>, fd: RawFd, told: libc::epoll_event, events: u32) {
    let mut event = libc::epoll_event { events, u64: told.u64 };
    // SAFETY: `event` is live for the call, which only reads it and refuses a number that is no
    // open descriptor of the poller's.
    unsafe { libc::epoll_ctl(epfd.as_raw_fd(), libc::EPOLL_CTL_MOD, fd, &raw mut event) };
}

/// Takes every byte a stream socket has to read, and drops them.
pub fn drained(fd: BorrowedFd<'_>) {
    let mut bytes = [0u8; 512];
    // SAFETY: `bytes` is writable for its whole length, and the call never waits.
    while unsafe { libc::recv(fd.as_raw_fd(), bytes.as_mut_ptr().cast(), bytes.len(), libc::MSG_DONTWAIT) } > 0 {}
}

/// Sends one byte on a stream socket, for its peer's poll to find; dropped when the stream is
/// full, whose peer is ready already.
pub fn nudge(fd: BorrowedFd<'_>) {
    // SAFETY: one byte of the call's own, read before it returns; it never waits or signals.
    let _ = unsafe { libc::send(fd.as_raw_fd(), [1u8].as_ptr().cast(), 1, libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL) };
}

/// The `madvise(2)` value of `MADV_POPULATE_READ` and `_WRITE` (Linux 5.14).
pub const MADV_POPULATE_READ: c_int = 22;
/// See [`MADV_POPULATE_READ`].
pub const MADV_POPULATE_WRITE: c_int = 23;
/// How a failed futex wait ended, as a [`WaitEnd`]: the word had changed, or the wait was woken
/// or interrupted. `None` for a wait that timed out.
pub fn wait_end(e: &io::Error) -> Option<WaitEnd> {
    match e.raw_os_error() {
        Some(libc::EAGAIN) => Some(WaitEnd::Changed),
        Some(libc::ETIMEDOUT) => None,
        _ => Some(WaitEnd::Interrupted),
    }
}

/// Whether `fd` is an event counter.
pub fn is_eventfd(fd: BorrowedFd<'_>) -> io::Result<bool> {
    let info = fs::read_to_string(format!("/proc/self/fdinfo/{}", fd.as_raw_fd()))?;
    Ok(info.contains("eventfd-count:"))
}

/// The path through which the kernel resolves descriptor `fd` (`/proc/self/fd/<n>`).
pub fn fd_path(fd: BorrowedFd<'_>) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()))
}

/// A directory opened for reading its entries and as the base of `*at` calls
/// (`O_RDONLY | O_DIRECTORY | O_CLOEXEC`).
pub fn open_dir(path: &Path) -> io::Result<OwnedFd> {
    Linux.openat(None, path, libc::O_RDONLY | libc::O_DIRECTORY | libc::O_CLOEXEC, 0)
}

/// The entries of the real directory `path`, sorted by name: the order real Linux gives depends
/// on the filesystem, so a scenario's would differ by host.
pub fn read_dir_of(path: &Path) -> io::Result<Vec<DirEntry>> {
    let mut out = Vec::new();
    for e in fs::read_dir(path)? {
        let e = e?;
        let t = e.file_type()?;
        let kind = if t.is_file() {
            FileKind::File
        } else if t.is_dir() {
            FileKind::Dir
        } else if t.is_symlink() {
            FileKind::Symlink
        } else {
            FileKind::Other
        };
        out.push(DirEntry::new(e.file_name(), kind));
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// The filesystem statistics of the real path `path` (`statfs(2)`).
pub fn statfs_of(path: &Path) -> io::Result<StatFs> {
    Linux.statfs(path)
}

/// `fsync(2)` of `fd`, or `fdatasync(2)` when `data_only`.
pub fn sync(fd: BorrowedFd<'_>, data_only: bool) -> io::Result<()> {
    if data_only { Linux.fdatasync(fd) } else { Linux.fsync(fd) }
}

/// `linkat(2)` naming the open file `from` at the real path `to`.
pub fn link_fd(from: BorrowedFd<'_>, to: &Path) -> io::Result<()> {
    // SAFETY: `AT_FDCWD` names the working directory for the length of any call, and is never
    // closed through this borrow.
    let at_cwd = unsafe { BorrowedFd::borrow_raw(libc::AT_FDCWD) };
    Linux.linkat(from, at_cwd, to)
}

/// `fstat(2)`.
pub fn fstat(fd: BorrowedFd<'_>) -> io::Result<Metadata> {
    Linux.fstat(fd)
}

/// `fstatfs(2)`: the filesystem statistics of the file `fd` is open on.
pub fn fstatfs(fd: BorrowedFd<'_>) -> io::Result<StatFs> {
    Linux.fstatfs(fd)
}

/// `statx(2)` of `fd` itself.
pub fn statx(fd: BorrowedFd<'_>, mask: StatxMask) -> io::Result<Statx> {
    Linux.statx(fd, mask)
}

/// `fallocate(2)`.
pub fn fallocate(fd: BorrowedFd<'_>, mode: FallocateFlags, at: u64, len: u64) -> io::Result<()> {
    Linux.fallocate(fd, mode, at, len)
}

/// `fgetxattr(2)`.
pub fn xattr_get(fd: BorrowedFd<'_>, name: &CStr, buf: &mut [u8]) -> io::Result<usize> {
    Linux.fgetxattr(fd, name, buf)
}

/// `fsetxattr(2)`.
pub fn xattr_set(fd: BorrowedFd<'_>, name: &CStr, value: &[u8], flags: XattrFlags) -> io::Result<()> {
    Linux.fsetxattr(fd, name, value, flags)
}

/// `flock(2)`.
pub fn flock(fd: BorrowedFd<'_>, op: FlockOp) -> io::Result<()> {
    Linux.flock(fd, op)
}

/// `fcntl(2)`'s open-file-description lock commands.
pub fn ofd(fd: BorrowedFd<'_>, command: OfdCommand, lock: &OfdLock) -> io::Result<OfdLock> {
    Linux.fcntl_ofd(fd, command, lock)
}

/// `open_by_handle_at(2)` of `handle` under `mount`, as a path (`O_PATH`): what it names is
/// checked before anything opens it for reading or writing.
pub fn open_by_handle(mount: BorrowedFd<'_>, handle: &FileHandle) -> io::Result<OwnedFd> {
    Linux.open_by_handle_at(mount, handle, libc::O_PATH | libc::O_CLOEXEC)
}

/// `open_by_handle_at(2)` of `handle` under `mount`, opened as `opts` say: as a path, reopened
/// with `opts`; or, where the filesystem refuses an `O_PATH` open (pidfs, under
/// `FD_PIDFS_ROOT`, whose descriptors also refuse a reopen), opened as that filesystem opens its
/// files, the one way it opens them (a pidfd is read-write whatever is asked).
pub fn open_by_handle_file(mount: BorrowedFd<'_>, handle: &FileHandle, opts: &fs::OpenOptions) -> io::Result<fs::File> {
    match open_by_handle(mount, handle) {
        Ok(path) => opts.open(fd_path(path.as_fd())),
        Err(e) if e.raw_os_error() == Some(libc::EINVAL) => Linux.open_by_handle_at(mount, handle, libc::O_RDONLY | libc::O_CLOEXEC).map(fs::File::from),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "sites")]
    use worldports::Signal;

    #[cfg(feature = "sites")]
    use super::kill_group;

    /// Group 0 (the caller's own) and 1 (every process the user may signal) are refused before
    /// any signal is sent; signal 0 is sent nowhere else either.
    #[test]
    #[cfg(feature = "sites")]
    fn a_group_below_two_is_refused_unsignalled() {
        for group in [-3, 0, 1] {
            let e = kill_group(group, Signal::from_raw(0)).expect_err("refused");
            assert_eq!(e.raw_os_error(), Some(libc::EINVAL), "group {group}");
        }
    }
}
