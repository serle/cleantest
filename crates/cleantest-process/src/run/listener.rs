//! The listener: the parent's side of the trap. Every call the filter does not allow stops its
//! thread and arrives here, where it is answered or reported.
//!
//! ```text
//!   a trapped call ─► read the thread log (so the caller has its simulated id) ─► by number:
//!     getpid, getppid, getuid, geteuid, getgid, getegid   the run's stated identity
//!     gettid                                              the caller's simulated id
//!     clone3, clone, by the thread inside spawn           let through
//!     tgkill or tkill of SIGABRT at the caller's own id   an abort: the run is over
//!     anything else                                       `trap.<name>`: the run's group is killed
//! ```
//!
//! The listener trusts nothing the run process wrote: a log whose indices lie ends the run as a
//! bypass.

use core::{ffi::c_int, sync::atomic::Ordering, time::Duration};
use std::{
    collections::BTreeMap,
    io,
    os::fd::{AsFd as _, AsRawFd as _, BorrowedFd, FromRawFd as _, OwnedFd},
    string::String,
    time::Instant,
};

use super::{
    Bypass, Ended, FaultKind, Outcome, TrapFault,
    block::{
        ENDED_FINISHED, ENDED_PANICKED, ENDED_REFUSED, FAULT_OVERFLOW, FAULT_RDPRU, FAULT_RDTSC, FAULT_RDTSCP, FAULT_VDSO, FAULT_WHOLE, OWN_IDS, OWN_IDS_FROM, RunBlock, TAG_ENDED, TAG_OWN,
        TAG_REGISTERED, TAG_SKIPPED, THREAD_IDS_FROM, WINDOW_HI, WINDOW_LO,
    },
    names::syscall_name,
};
use crate::{death::Death, kernel, launch::Started, sys};

/// A trapped call, as the kernel hands it over (`struct seccomp_notif`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Notification {
    id: u64,
    pid: u32,
    flags: u32,
    nr: c_int,
    arch: u32,
    ip: u64,
    args: [u64; 6],
}

/// The answer to a trapped call (`struct seccomp_notif_resp`).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default)]
struct Response {
    id: u64,
    val: i64,
    error: i32,
    flags: u32,
}

const _: () = assert!(size_of::<Notification>() == 80 && size_of::<Response>() == 24);

/// `SECCOMP_IOCTL_NOTIF_RECV`, `_SEND` and `_SET_FLAGS`.
const NOTIF_RECV: libc::c_ulong = 0xc050_2100;
const NOTIF_SEND: libc::c_ulong = 0xc018_2101;
const NOTIF_SET_FLAGS: libc::c_ulong = 0x4008_2104;
/// `SECCOMP_USER_NOTIF_FLAG_CONTINUE`: the kernel runs the call as it was made.
const CONTINUE: u32 = 1;
/// `SECCOMP_USER_NOTIF_FD_SYNC_WAKE_UP`: the caller is woken on the listener's processor.
const SYNC_WAKE_UP: u64 = 1;

/// What the listener makes of one call.
enum Answer {
    /// The call returns this value.
    Value(i64),
    /// The kernel runs the call.
    Continue,
    /// The run is over: the program aborted.
    Abort,
    /// The run is over: a call the trap does not serve.
    Bypass(Bypass),
}

/// The threads of the run, as the log names them.
#[derive(Default)]
struct Threads {
    /// Real thread id to simulated id, of every live thread.
    ids: BTreeMap<u32, u32>,
    /// How many of the program's threads have registered, live or not.
    registered: u32,
    /// How many ids are taken: registered threads and skipped spawns.
    numbered: u32,
    /// How many of the simulator's own threads have registered.
    own: u32,
    /// The log broke its own rules.
    broken: bool,
}

impl Threads {
    /// Reads the log's new entries.
    fn read(&mut self, block: &RunBlock) {
        let limit = block.input.thread_ids.load(Ordering::Relaxed);
        let whole = block.log.0.drain(|tag, tid| match tag {
            TAG_REGISTERED => {
                // The entering thread answers the process's own id; the threads after it are
                // numbered by the order they were spawned in.
                let id = if self.numbered == 0 {
                    block.input.pid.load(Ordering::Relaxed)
                } else {
                    THREAD_IDS_FROM + self.numbered - 1
                };
                if self.numbered > limit {
                    self.broken = true;
                }
                self.ids.insert(tid, id);
                self.numbered += 1;
                self.registered += 1;
            }
            TAG_SKIPPED => self.numbered += 1,
            TAG_OWN => {
                if self.own >= OWN_IDS {
                    self.broken = true;
                }
                self.ids.insert(tid, OWN_IDS_FROM + self.own);
                self.own += 1;
            }
            TAG_ENDED => {
                self.ids.remove(&tid);
            }
            _ => self.broken = true,
        });
        if !whole {
            self.broken = true;
        }
    }
}

/// Takes the run's listener, serves it until the run ends, and reads the end.
pub(super) fn attend(block: &RunBlock, started: &Started, limit: Duration) -> io::Result<Ended> {
    let deadline = Instant::now() + limit;
    let pidfd = started.pidfd.as_fd();
    let mut threads = Threads::default();
    let mut verdict = None;
    let mut timed_out = false;
    match take_listener(block, pidfd, deadline)? {
        Some(listener) => {
            let listener = listener.as_fd();
            loop {
                let mut fds = [
                    libc::pollfd {
                        fd: listener.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                    libc::pollfd {
                        fd: pidfd.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    },
                ];
                let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                    timed_out = true;
                    break;
                };
                if kernel::poll(&mut fds, Some(left))? == 0 {
                    continue;
                }
                if fds[0].revents & libc::POLLIN != 0 {
                    let Some(call) = receive(listener)? else { continue };
                    threads.read(block);
                    match answer(block, &threads, &call) {
                        Answer::Value(val) => send(listener, Response { id: call.id, val, error: 0, flags: 0 })?,
                        Answer::Continue => send(
                            listener,
                            Response {
                                id: call.id,
                                val: 0,
                                error: 0,
                                flags: CONTINUE,
                            },
                        )?,
                        end @ (Answer::Abort | Answer::Bypass(_)) => {
                            verdict = Some(end);
                            break;
                        }
                    }
                } else if fds[0].revents != 0 || fds[1].revents != 0 {
                    // The filter's last thread is gone, or the process has ended.
                    break;
                }
            }
        }
        None => timed_out = sys::ended(pidfd)?.is_none(),
    }
    // The run is over, by its own end or by this kill: the whole group, so nothing it started
    // outlives it. The caller's call, if one is held, never returns.
    // SAFETY: `kill` of a negative pid signals the group the run leads, which `Launch` made
    // for it alone; the zombie holds the group's id until it is reaped below.
    unsafe { libc::kill(-started.pid, libc::SIGKILL) };
    let status = loop {
        if let Some(status) = sys::ended_status(pidfd)? {
            break status;
        }
        sys::readable(pidfd, -1)?;
    };
    sys::reap(pidfd)?;
    threads.read(block);

    let outcome = match verdict {
        Some(Answer::Bypass(bypass)) => Outcome::Bypass(bypass),
        Some(Answer::Abort) => Outcome::Aborted,
        _ if timed_out => Outcome::TimedOut,
        _ if threads.broken => Outcome::Bypass(Bypass {
            name: String::from("trap.thread_log"),
            window: false,
            thread: None,
        }),
        _ => read_end(block, status),
    };
    Ok(Ended {
        outcome,
        pid: started.pid,
        threads: threads.registered,
    })
}

/// Waits for the run process to arm its trap, and takes a copy of its listener; `None` when
/// the process ended first, or the deadline passed.
fn take_listener(block: &RunBlock, pidfd: BorrowedFd<'_>, deadline: Instant) -> io::Result<Option<OwnedFd>> {
    let number = loop {
        let said = block.state.listener.load(Ordering::Acquire);
        if said != 0 {
            break said - 1;
        }
        if sys::ended(pidfd)?.is_some() || Instant::now() >= deadline {
            return Ok(None);
        }
        drop(kernel::futex_wait(&block.state.listener, 0, Some(Duration::from_millis(10))));
    };
    // SAFETY: `pidfd_getfd` takes two integers and a zero; it duplicates a descriptor of a
    // child this process may trace. A number the child made up names at worst some other
    // descriptor of the child's, on which the ioctls below fail.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_getfd, pidfd.as_raw_fd(), number, 0) };
    let Ok(fd) = c_int::try_from(fd) else {
        return Err(io::Error::other("pidfd_getfd answered out of range"));
    };
    if fd < 0 {
        let e = io::Error::last_os_error();
        // The process died between its word and this call.
        return if sys::ended(pidfd)?.is_some() { Ok(None) } else { Err(e) };
    }
    // SAFETY: a descriptor the kernel just made for this process, owned by nothing else.
    let listener = unsafe { OwnedFd::from_raw_fd(fd) };
    let flags = SYNC_WAKE_UP;
    // SAFETY: the ioctl reads one live `u64`. A failure only costs the wake-up hint.
    unsafe { libc::ioctl(listener.as_raw_fd(), NOTIF_SET_FLAGS, &raw const flags) };
    block.state.taken.store(1, Ordering::Release);
    kernel::futex_wake(&block.state.taken, u32::MAX);
    Ok(Some(listener))
}

/// Receives one trapped call; `None` when the caller was gone before it was read.
fn receive(listener: BorrowedFd<'_>) -> io::Result<Option<Notification>> {
    let mut call = Notification::default();
    // SAFETY: the ioctl writes one live struct of the kernel's own layout, zeroed as the
    // kernel requires.
    if unsafe { libc::ioctl(listener.as_raw_fd(), NOTIF_RECV, &raw mut call) } == 0 {
        return Ok(Some(call));
    }
    let e = io::Error::last_os_error();
    if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::EINTR)) { Ok(None) } else { Err(e) }
}

/// Sends the answer to a trapped call; a caller that has died meanwhile is no error.
fn send(listener: BorrowedFd<'_>, response: Response) -> io::Result<()> {
    // SAFETY: the ioctl reads one live struct of the kernel's own layout.
    if unsafe { libc::ioctl(listener.as_raw_fd(), NOTIF_SEND, &raw const response) } == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() == Some(libc::ENOENT) { Ok(()) } else { Err(e) }
}

/// Decides one call.
fn answer(block: &RunBlock, threads: &Threads, call: &Notification) -> Answer {
    let input = &block.input;
    let nr = libc::c_long::from(call.nr);
    let simulated = threads.ids.get(&call.pid).copied();
    let bypass = |window: bool| {
        let name = match u32::try_from(call.nr).ok().and_then(syscall_name) {
            Some(name) => std::format!("trap.{name}"),
            None => std::format!("trap.syscall_{}", call.nr),
        };
        Answer::Bypass(Bypass { name, window, thread: simulated })
    };
    if threads.broken {
        return Answer::Bypass(Bypass {
            name: String::from("trap.thread_log"),
            window: false,
            thread: None,
        });
    }
    let overlaps = |addr: u64, len: u64| addr < WINDOW_HI as u64 && addr.saturating_add(len) > WINDOW_LO as u64;
    let [a0, a1, a2, _, a4, _] = call.args;
    // The C library's `abort` signals the calling thread by the id `gettid` answered it: the
    // simulated one.
    let own = |tid: u64| simulated.is_some_and(|id| tid == u64::from(id));
    match nr {
        libc::SYS_getpid => Answer::Value(i64::from(input.pid.load(Ordering::Relaxed))),
        libc::SYS_getppid => Answer::Value(i64::from(input.ppid.load(Ordering::Relaxed))),
        libc::SYS_getuid => Answer::Value(i64::from(input.ids[0].load(Ordering::Relaxed))),
        libc::SYS_geteuid => Answer::Value(i64::from(input.ids[1].load(Ordering::Relaxed))),
        libc::SYS_getgid => Answer::Value(i64::from(input.ids[2].load(Ordering::Relaxed))),
        libc::SYS_getegid => Answer::Value(i64::from(input.ids[3].load(Ordering::Relaxed))),
        libc::SYS_gettid => simulated.map_or_else(|| bypass(false), |id| Answer::Value(i64::from(id))),
        libc::SYS_clone3 | libc::SYS_clone if call.pid != 0 && block.state.inside_spawn.load(Ordering::Acquire) == call.pid => Answer::Continue,
        libc::SYS_tgkill if a2 == libc::SIGABRT.cast_unsigned().into() && own(a1) => Answer::Abort,
        libc::SYS_tkill if a1 == libc::SIGABRT.cast_unsigned().into() && own(a0) => Answer::Abort,
        libc::SYS_mmap | libc::SYS_munmap | libc::SYS_mprotect | libc::SYS_madvise | libc::SYS_pkey_mprotect => bypass(overlaps(a0, a1)),
        libc::SYS_mremap => bypass(overlaps(a0, a1) || overlaps(a4, a2)),
        _ => bypass(false),
    }
}

/// Reads how the run ended, from the ring and the process's status. The process has ended.
fn read_end(block: &RunBlock, status: std::process::ExitStatus) -> Outcome {
    let fault = &block.fault;
    if fault.state.load(Ordering::Acquire) == FAULT_WHOLE {
        let kind = match fault.kind.load(Ordering::Relaxed) {
            FAULT_OVERFLOW => FaultKind::StackOverflow,
            FAULT_VDSO => FaultKind::Vdso,
            FAULT_RDTSC => FaultKind::Rdtsc,
            FAULT_RDTSCP => FaultKind::Rdtscp,
            FAULT_RDPRU => FaultKind::Rdpru,
            _ => FaultKind::Other,
        };
        return Outcome::Fault(TrapFault {
            kind,
            signal: fault.signal.load(Ordering::Relaxed).cast_signed(),
            addr: usize::try_from(fault.addr.load(Ordering::Relaxed)).unwrap_or(usize::MAX),
            ip: usize::try_from(fault.ip.load(Ordering::Relaxed)).unwrap_or(usize::MAX),
        });
    }
    let text = |bytes: std::vec::Vec<u8>| String::from_utf8_lossy(&bytes).into_owned();
    match block.state.ended.load(Ordering::Acquire) {
        // SAFETY: the run process, the area's one writer, has ended and been reaped.
        ENDED_FINISHED => Outcome::Finished(text(unsafe { block.output.get() })),
        // SAFETY: as above.
        ENDED_PANICKED => Outcome::Panicked(text(unsafe { block.panic.get() })),
        // SAFETY: as above.
        ENDED_REFUSED => Outcome::Refused(text(unsafe { block.panic.get() })),
        _ => Death::of(status, None).map_or(Outcome::Exited(status), Outcome::Died),
    }
}
