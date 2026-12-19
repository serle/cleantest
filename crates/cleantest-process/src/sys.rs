//! The kernel calls the world makes to run its children: the world's own machinery, never a SUT's
//! door (a SUT's calls go through `w.os()`). Each takes typed arguments, so none can reach UB.

use core::{
    ffi::{CStr, c_char, c_int},
    marker::PhantomData,
    mem::MaybeUninit,
    ptr,
};
use std::{
    boxed::Box,
    ffi::CString,
    io,
    os::{
        fd::{AsRawFd, BorrowedFd, FromRawFd, OwnedFd, RawFd},
        unix::process::ExitStatusExt as _,
    },
    process::ExitStatus,
    vec::Vec,
};

// glibc's spawn that returns the child's pidfd, and the PID a pidfd names (glibc 2.39 on; the
// `libc` crate declares neither). The signatures are `<spawn.h>`'s and `<sys/pidfd.h>`'s.
unsafe extern "C" {
    /// `pidfd_spawn(3)`: `posix_spawn(3)` with the child made by `clone3`'s `CLONE_PIDFD`; writes
    /// the child's pidfd (close-on-exec) to `pidfd` and returns 0, or returns an errno.
    unsafe fn pidfd_spawn(
        pidfd: *mut c_int,
        path: *const c_char,
        file_actions: *const libc::posix_spawn_file_actions_t,
        attrp: *const libc::posix_spawnattr_t,
        argv: *const *mut c_char,
        envp: *const *mut c_char,
    ) -> c_int;
    /// `pidfd_getpid(3)`: the PID the pidfd `fd` names in this process's PID namespace, or -1 and
    /// `errno`.
    unsafe fn pidfd_getpid(fd: c_int) -> libc::pid_t;
}

/// A `-1` as the thread's `errno`.
fn check(r: c_int) -> io::Result<c_int> {
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(r) }
}
/// A `posix_spawn` family result: 0, or the errno itself.
fn check_spawn(r: c_int) -> io::Result<()> {
    if r == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(r)) }
}

/// How a child ended, as `waitid` reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ended {
    /// It exited with this status.
    Exited(i32),
    /// A signal ended it.
    Signalled(i32),
}

/// Returns how the child `pidfd` names ended, or `None` while it runs; with `WNOWAIT`, so the
/// zombie stays for its handle to reap.
pub fn ended(pidfd: BorrowedFd<'_>) -> io::Result<Option<Ended>> {
    let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
    let id = libc::id_t::try_from(pidfd.as_raw_fd()).map_err(|_| io::Error::from_raw_os_error(libc::EBADF))?;
    // SAFETY: `info` is a writable `siginfo_t`; `pidfd` is open for the call.
    check(unsafe { libc::waitid(libc::P_PIDFD, id, info.as_mut_ptr(), libc::WEXITED | libc::WNOWAIT | libc::WNOHANG) })?;
    // SAFETY: zeroed is a valid `siginfo_t`, and `waitid` filled it or left it zero.
    let info = unsafe { info.assume_init() };
    // SAFETY: `si_pid` is read from a `siginfo_t` of `SIGCHLD`'s layout, which `waitid` writes; 0
    // when nothing has ended (`WNOHANG`).
    if unsafe { info.si_pid() } == 0 {
        return Ok(None);
    }
    // SAFETY: as above, `si_status` of a `waitid` result.
    let status = unsafe { info.si_status() };
    Ok(Some(if info.si_code == libc::CLD_EXITED { Ended::Exited(status) } else { Ended::Signalled(status) }))
}

/// Returns how the child `pidfd` names ended as a wait status (`WCOREDUMP` set when the kernel
/// took the core-dump path), or `None` while it runs; with `WNOWAIT`, as [`ended`].
pub fn ended_status(pidfd: BorrowedFd<'_>) -> io::Result<Option<ExitStatus>> {
    let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
    let id = libc::id_t::try_from(pidfd.as_raw_fd()).map_err(|_| io::Error::from_raw_os_error(libc::EBADF))?;
    // SAFETY: `info` is a writable `siginfo_t`; `pidfd` is open for the call.
    check(unsafe { libc::waitid(libc::P_PIDFD, id, info.as_mut_ptr(), libc::WEXITED | libc::WNOWAIT | libc::WNOHANG) })?;
    // SAFETY: zeroed is a valid `siginfo_t`, and `waitid` filled it or left it zero.
    let info = unsafe { info.assume_init() };
    // SAFETY: as in `ended`.
    if unsafe { info.si_pid() } == 0 {
        return Ok(None);
    }
    // SAFETY: as in `ended`.
    let status = unsafe { info.si_status() };
    /// The wait status's bit for a core dump (`WCOREDUMP`).
    const WCOREDUMP_BIT: c_int = 0x80;
    Ok(Some(ExitStatus::from_raw(match info.si_code {
        libc::CLD_EXITED => (status & 0xff) << 8,
        libc::CLD_DUMPED => status | WCOREDUMP_BIT,
        _ => status,
    })))
}

/// Reaps the ended child `pidfd` names.
pub fn reap(pidfd: BorrowedFd<'_>) -> io::Result<()> {
    let mut info = MaybeUninit::<libc::siginfo_t>::zeroed();
    let id = libc::id_t::try_from(pidfd.as_raw_fd()).map_err(|_| io::Error::from_raw_os_error(libc::EBADF))?;
    // SAFETY: as in `ended`; without `WNOWAIT` the zombie is reaped.
    check(unsafe { libc::waitid(libc::P_PIDFD, id, info.as_mut_ptr(), libc::WEXITED | libc::WNOHANG) }).map(drop)
}

/// Sends `signal` to the process `pidfd` names.
pub fn send_signal(pidfd: BorrowedFd<'_>, signal: c_int) -> io::Result<()> {
    // SAFETY: `pidfd` is open for the call; a null `siginfo` and no flags.
    let r = unsafe { libc::syscall(libc::SYS_pidfd_send_signal, pidfd.as_raw_fd(), signal, ptr::null::<libc::siginfo_t>(), 0) };
    if r < 0 { Err(io::Error::last_os_error()) } else { Ok(()) }
}

/// Waits up to `ms` milliseconds for `fd` to become readable; `true` when it is.
pub fn readable(fd: BorrowedFd<'_>, ms: c_int) -> io::Result<bool> {
    let mut p = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: one live `pollfd`.
    let n = check(unsafe { libc::poll(&raw mut p, 1, ms) })?;
    Ok(n > 0)
}

/// Asks the kernel to `SIGKILL` this process when the thread that forked it exits.
pub fn die_with_parent() -> io::Result<()> {
    // SAFETY: an integer option and argument, no pointer.
    check(unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) }).map(drop)
}

/// Ends this process at once with `SIGKILL`: a `kill:` point's action.
pub fn kill_self() -> ! {
    // SAFETY: no argument.
    let me = unsafe { libc::getpid() };
    // SAFETY: no pointer argument; the signal cannot be caught.
    unsafe { libc::kill(me, libc::SIGKILL) };
    // SAFETY: `_exit` takes an integer; reached only if the kill above did not end the process.
    unsafe { libc::_exit(137) }
}

/// Ends the calling thread where it stands: no destructor of it runs, its thread-locals'
/// included, and its stack stays mapped. Never for a process's last thread, whose status it
/// would set to 0.
pub fn exit_thread() -> ! {
    loop {
        // SAFETY: `exit` ends the calling thread alone; nothing of it is used again, and what its
        // frames own stays in memory, owned by nobody.
        unsafe { libc::syscall(libc::SYS_exit, 0) };
    }
}

/// Ends this process with `status` without running destructors or `atexit` handlers: a child
/// whose outcome is written, or a forked child after its closure.
pub fn exit_now(status: c_int) -> ! {
    // SAFETY: `_exit` takes an integer and never returns.
    unsafe { libc::_exit(status) }
}

/// A standard stream of a child.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stream {
    /// Descriptor 0.
    Stdin = 0,
    /// Descriptor 1.
    Stdout = 1,
    /// Descriptor 2.
    Stderr = 2,
}

/// A spawn's file actions: what the child's descriptors become between its `clone` and its
/// `exec`. Each action names a descriptor of this process, borrowed for `'fd` so it stays open
/// until the spawn.
pub struct FileActions<'fd> {
    /// Boxed: glibc initialises the object in place, and it does not move after.
    raw: Box<libc::posix_spawn_file_actions_t>,
    fds: PhantomData<BorrowedFd<'fd>>,
}

impl<'fd> FileActions<'fd> {
    /// Returns an empty list of actions.
    pub fn new() -> io::Result<Self> {
        let mut raw = Box::new(MaybeUninit::<libc::posix_spawn_file_actions_t>::uninit());
        // SAFETY: `raw` is writable; `init` initialises it.
        check_spawn(unsafe { libc::posix_spawn_file_actions_init(raw.as_mut_ptr()) })?;
        // SAFETY: initialised just above.
        let raw = unsafe { raw.assume_init() };
        Ok(Self { raw, fds: PhantomData })
    }
    /// Makes `fd` the child's stream `to`: a `dup2`, whose copy has no close-on-exec.
    pub fn redirect(&mut self, fd: BorrowedFd<'fd>, to: Stream) -> io::Result<()> {
        // SAFETY: `raw` is initialised; the action records two numbers, and acts only in the child,
        // on its own copies, while `fd` is still open (`'fd`).
        check_spawn(unsafe { libc::posix_spawn_file_actions_adddup2(&raw mut *self.raw, fd.as_raw_fd(), to as c_int) })
    }
    /// Keeps `fd` open across the child's `exec` at its own number: a `dup2` of a descriptor onto
    /// itself, on which glibc (2.29 on) clears the child's close-on-exec flag and leaves this
    /// process's as it is.
    pub fn keep(&mut self, fd: BorrowedFd<'fd>) -> io::Result<()> {
        // SAFETY: as in `redirect`.
        check_spawn(unsafe { libc::posix_spawn_file_actions_adddup2(&raw mut *self.raw, fd.as_raw_fd(), fd.as_raw_fd()) })
    }
    /// Makes `fd` the child's descriptor `number`: a `dup2`, whose copy has no close-on-exec.
    pub fn give(&mut self, fd: BorrowedFd<'fd>, number: RawFd) -> io::Result<()> {
        // SAFETY: as in `redirect`; a number out of range is refused with an error.
        check_spawn(unsafe { libc::posix_spawn_file_actions_adddup2(&raw mut *self.raw, fd.as_raw_fd(), number) })
    }
}

impl Drop for FileActions<'_> {
    fn drop(&mut self) {
        // SAFETY: initialised in `new`, destroyed once.
        unsafe { libc::posix_spawn_file_actions_destroy(&raw mut *self.raw) };
    }
}

/// A spawn's attributes: the signal mask and dispositions the child starts with.
pub struct SpawnAttr {
    /// Boxed, as [`FileActions`]'s.
    raw: Box<libc::posix_spawnattr_t>,
}

impl SpawnAttr {
    /// Returns the attributes `std::process::Command` gives a child: the spawning thread's signal
    /// mask, and `SIGPIPE` back at its default action. The Rust runtime ignores `SIGPIPE` in this
    /// process and an ignored signal stays ignored across `exec`; a caught one goes back to its
    /// default at the `exec` anyway.
    pub fn like_command() -> io::Result<Self> {
        let mut raw = Box::new(MaybeUninit::<libc::posix_spawnattr_t>::uninit());
        // SAFETY: `raw` is writable; `init` initialises it.
        check_spawn(unsafe { libc::posix_spawnattr_init(raw.as_mut_ptr()) })?;
        // SAFETY: initialised just above.
        let mut attr = Self { raw: unsafe { raw.assume_init() } };
        let mut set = MaybeUninit::<libc::sigset_t>::uninit();
        // SAFETY: `set` is writable; `sigemptyset` initialises it.
        check(unsafe { libc::sigemptyset(set.as_mut_ptr()) })?;
        // SAFETY: `set` was initialised just above.
        check(unsafe { libc::sigaddset(set.as_mut_ptr(), libc::SIGPIPE) })?;
        // SAFETY: `raw` is initialised and `set` is an initialised set, which the call copies.
        check_spawn(unsafe { libc::posix_spawnattr_setsigdefault(&raw mut *attr.raw, set.as_ptr()) })?;
        let flags = libc::c_short::try_from(libc::POSIX_SPAWN_SETSIGDEF).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
        // SAFETY: `raw` is initialised; an integer argument.
        check_spawn(unsafe { libc::posix_spawnattr_setflags(&raw mut *attr.raw, flags) })?;
        Ok(attr)
    }
}

impl SpawnAttr {
    /// Makes the child the leader of a process group of its own, whose id is its PID, so the group
    /// can be killed whole: the child and any process it starts that stays in the group.
    pub fn in_own_group(mut self) -> io::Result<Self> {
        // SAFETY: `raw` is initialised; an integer argument (0: the child's own PID).
        check_spawn(unsafe { libc::posix_spawnattr_setpgroup(&raw mut *self.raw, 0) })?;
        let mut flags: libc::c_short = 0;
        // SAFETY: `raw` is initialised; `flags` is a writable `c_short`.
        check_spawn(unsafe { libc::posix_spawnattr_getflags(&raw const *self.raw, &raw mut flags) })?;
        let group = libc::c_short::try_from(libc::POSIX_SPAWN_SETPGROUP).map_err(|_| io::Error::from_raw_os_error(libc::EINVAL))?;
        // SAFETY: `raw` is initialised; an integer argument.
        check_spawn(unsafe { libc::posix_spawnattr_setflags(&raw mut *self.raw, flags | group) })?;
        Ok(self)
    }
}

impl Drop for SpawnAttr {
    fn drop(&mut self) {
        // SAFETY: initialised in `like_command`, destroyed once.
        unsafe { libc::posix_spawnattr_destroy(&raw mut *self.raw) };
    }
}

/// Starts the program at `path` with `argv` and `envp`, its descriptors set by `actions` and its
/// signals by `attr`, and returns its pidfd: the kernel makes it with the child, so it names that
/// child even when the child has already exited and been reaped and its PID reused.
pub fn spawn(path: &CStr, argv: &[CString], envp: &[CString], actions: &FileActions<'_>, attr: &SpawnAttr) -> io::Result<OwnedFd> {
    let argv = with_null(argv);
    let envp = with_null(envp);
    let mut pidfd: c_int = -1;
    // SAFETY: `path` and each string `argv` and `envp` point to are NUL-terminated and live
    // across the call, and each array ends in a null; `actions` and `attr` are initialised; the
    // call writes `pidfd` only, and the child's `exec` reads the strings, never writes them.
    check_spawn(unsafe { pidfd_spawn(&raw mut pidfd, path.as_ptr(), &raw const *actions.raw, &raw const *attr.raw, argv.as_ptr(), envp.as_ptr()) })?;
    // SAFETY: the spawn returned 0, so `pidfd` is a descriptor it just made, which nobody else
    // owns.
    Ok(unsafe { OwnedFd::from_raw_fd(pidfd) })
}

/// The strings' pointers, then a null: the array `exec` takes.
fn with_null(strings: &[CString]) -> Vec<*mut c_char> {
    strings.iter().map(|s| s.as_ptr().cast_mut()).chain([ptr::null_mut()]).collect()
}

/// Returns the PID the pidfd `pidfd` names, in this process's PID namespace.
pub fn pidfd_pid(pidfd: BorrowedFd<'_>) -> io::Result<c_int> {
    // SAFETY: `pidfd` is open for the call, which reads its `/proc/self/fdinfo` entry.
    check(unsafe { pidfd_getpid(pidfd.as_raw_fd()) })
}
