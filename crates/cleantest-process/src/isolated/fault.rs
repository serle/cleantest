//! The fault report: a handler for `SIGSEGV`, `SIGBUS`, `SIGILL` and `SIGFPE`, installed in a
//! fork server's worker on the test body's thread, which runs on an alternate stack, writes one
//! fixed-size record down the ring saying what faulted and where, and re-raises the signal so the
//! process still ends by it.
//!
//! A worker is forked before `main`, so std's own overflow handler (installed by its runtime's
//! start-up) is not in it; a re-exec'd child has std's, and needs none of this. The handler tells
//! a stack overflow from any other bad access by the body thread's stack bounds, read with
//! `pthread_getattr_np` before the body runs: a fault in the guard region just below the stack's
//! lowest address is the stack running out (measured: 0x148 bytes below it).
//!
//! A fault in the guard region is probably an overflow, not certainly: a wild write that lands
//! there reads the same.
//!
//! The handler also says where a signal came from: one the kernel raised without an address
//! (`SI_KERNEL`, as a general-protection fault through a non-canonical address gives) reports no
//! address; one a process sent (`kill`, `tgkill`/`raise`, `sigqueue`, a message queue's
//! notification) reports the sender, never an access; and any other sent signal (`si_code` below
//! zero, such as a POSIX timer's, whose `si_pid` holds the timer's id) reports neither.
//!
//! Only the body's thread has an alternate stack. A thread the body starts that overflows its
//! own stack has nowhere to run the handler, so the kernel ends the process with no report: the
//! test reads "killed by SIGSEGV" alone.
//!
//! The handler is async-signal-safe: no allocation, lock or formatting; atomics, a fixed buffer, a
//! lock-free ring push, and `signal`/`raise`.

use core::{
    ffi::{c_int, c_void},
    mem,
    ptr::{self, NonNull},
    sync::atomic::{AtomicI32, AtomicPtr, AtomicUsize, Ordering},
};
use std::io;

use crate::{
    RingFile,
    death::{Fault, names_sender},
    ring::Producer,
};

/// The signals a fault raises, each reported.
const FAULTS: [c_int; 4] = [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE];

/// The alternate stack's size: the handler's frame and the kernel's signal frame, with room to
/// spare beside `SIGSTKSZ`. A guard page sits below it, as below std's.
const ALT_STACK: usize = 64 * 1024;

/// A page, the least the guard region below a thread's stack spans.
const PAGE: usize = 4096;

/// The ring the handler writes to; null before [`arm`].
static RING: AtomicPtr<RingFile<Producer>> = AtomicPtr::new(ptr::null_mut());
/// The worker's PID: a process the body forks inherits the handler, and must not report.
static WORKER: AtomicI32 = AtomicI32::new(0);
/// The body thread's id, and its stack: lowest address, size, guard size.
static BODY_TID: AtomicI32 = AtomicI32::new(0);
static STACK_LO: AtomicUsize = AtomicUsize::new(0);
static STACK_SIZE: AtomicUsize = AtomicUsize::new(0);
static GUARD: AtomicUsize = AtomicUsize::new(0);

/// Gives the handler the worker's ring, which lives until the worker exits.
pub(super) fn arm(ring: &'static RingFile<Producer>) {
    // SAFETY: `getpid` takes no argument.
    WORKER.store(unsafe { libc::getpid() }, Ordering::Relaxed);
    RING.store(ptr::from_ref(ring).cast_mut(), Ordering::Release);
}

/// Records the calling thread (the body's) and its stack's bounds, gives it an alternate stack,
/// and installs the handler for every fault signal.
///
/// # Errors
///
/// The error of `pthread_getattr_np`, `sigaltstack` or `sigaction`.
pub(super) fn install_on_this_thread() -> io::Result<()> {
    let (lo, size, guard) = this_stack()?;
    // SAFETY: `gettid` takes no argument.
    BODY_TID.store(unsafe { libc::gettid() }, Ordering::Relaxed);
    STACK_LO.store(lo, Ordering::Relaxed);
    STACK_SIZE.store(size, Ordering::Relaxed);
    GUARD.store(guard, Ordering::Relaxed);
    let ss = libc::stack_t {
        ss_sp: alternate_stack()?.cast(),
        ss_flags: 0,
        ss_size: ALT_STACK,
    };
    // SAFETY: `ss` names a writable region that lives as long as the process; no old stack is
    // asked for.
    if unsafe { libc::sigaltstack(&raw const ss, ptr::null_mut()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: an all-zero `sigaction` is valid: an empty mask, no flags, a null handler.
    let mut sa: libc::sigaction = unsafe { mem::zeroed() };
    sa.sa_sigaction = on_fault as *const () as usize;
    sa.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
    for sig in FAULTS {
        // SAFETY: `sa` is initialised, with a handler of the `SA_SIGINFO` signature; no old action
        // is asked for.
        if unsafe { libc::sigaction(sig, &raw const sa, ptr::null_mut()) } != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Maps an alternate stack of [`ALT_STACK`] bytes with a guard page below it, so a handler that
/// runs past its end faults rather than writing over another mapping; returns its lowest usable
/// address. Never unmapped: the kernel may switch to it until the process exits.
fn alternate_stack() -> io::Result<*mut c_void> {
    // SAFETY: `sysconf` reads a configuration value; an integer argument.
    let page = usize::try_from(unsafe { libc::sysconf(libc::_SC_PAGESIZE) }).unwrap_or(PAGE);
    // SAFETY: a new anonymous private mapping at an address the kernel picks; nothing is
    // replaced.
    let base = unsafe {
        libc::mmap(
            ptr::null_mut(),
            page + ALT_STACK,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_STACK,
            -1,
            0,
        )
    };
    if base == libc::MAP_FAILED {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the first page of the mapping just made, which nothing uses.
    if unsafe { libc::mprotect(base, page, libc::PROT_NONE) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `page` bytes into a mapping of `page + ALT_STACK` bytes.
    Ok(unsafe { base.byte_add(page) })
}

/// The calling thread's stack: its lowest address, its size and the size of the guard region
/// below it.
fn this_stack() -> io::Result<(usize, usize, usize)> {
    // SAFETY: an all-zero `pthread_attr_t` is storage for `pthread_getattr_np` to initialise.
    let mut attr: libc::pthread_attr_t = unsafe { mem::zeroed() };
    // SAFETY: `pthread_self` takes no argument.
    let me = unsafe { libc::pthread_self() };
    // SAFETY: `attr` is writable; `me` names the calling thread.
    let r = unsafe { libc::pthread_getattr_np(me, &raw mut attr) };
    if r != 0 {
        return Err(io::Error::from_raw_os_error(r));
    }
    let mut lo: *mut c_void = ptr::null_mut();
    let mut size = 0;
    let mut guard = 0;
    // SAFETY: `attr` was initialised just above; the out-pointers are writable.
    let a = unsafe { libc::pthread_attr_getstack(&raw const attr, &raw mut lo, &raw mut size) };
    // SAFETY: as above.
    let g = unsafe { libc::pthread_attr_getguardsize(&raw const attr, &raw mut guard) };
    // SAFETY: `attr` was initialised by `pthread_getattr_np` and is destroyed once.
    unsafe { libc::pthread_attr_destroy(&raw mut attr) };
    if a != 0 || g != 0 {
        return Err(io::Error::from_raw_os_error(if a != 0 { a } else { g }));
    }
    Ok((lo.addr(), size, guard))
}

/// The handler, on the alternate stack: reports the fault, then restores the default action and
/// re-raises, so the process ends by the signal (and its status says so).
extern "C" fn on_fault(sig: c_int, info: *mut libc::siginfo_t, _: *mut c_void) {
    // SAFETY: the kernel passes a valid `siginfo_t` to a `SA_SIGINFO` handler.
    let info = unsafe { &*info };
    let code = info.si_code;
    // SAFETY: `getpid` takes no argument.
    let me = unsafe { libc::getpid() };
    let ours = me == WORKER.load(Ordering::Relaxed);
    if ours && let Some(ring) = NonNull::new(RING.load(Ordering::Acquire)) {
        let (addr, sender) = if names_sender(code) {
            // SAFETY: for these codes the kernel fills `si_pid` with the sender's PID.
            (0, unsafe { info.si_pid() })
        } else if code <= 0 || code == libc::SI_KERNEL {
            // Sent by no process this can name, or raised by the kernel with no address.
            (0, 0)
        } else {
            // SAFETY: a fault the CPU raised carries `si_addr`.
            (unsafe { info.si_addr() }.addr(), 0)
        };
        // SAFETY: `gettid` takes no argument.
        let on_body = unsafe { libc::gettid() } == BODY_TID.load(Ordering::Relaxed);
        let report = Fault {
            signal: sig,
            code,
            addr,
            sender,
            stack_lo: STACK_LO.load(Ordering::Relaxed),
            stack_size: STACK_SIZE.load(Ordering::Relaxed),
            overflow: on_body && code > 0 && code != libc::SI_KERNEL && is_overflow(sig, addr),
            on_body,
        };
        // SAFETY: `arm` stored a ring the worker never drops (it ends with `_exit`); its producer
        // is shared with the worker's main thread only through its own lock, which `push_now`
        // tries and never waits on.
        let _ = unsafe { ring.as_ref() }.push_now(&report.to_record());
    }
    // SAFETY: `SIG_DFL` is a valid disposition for `sig`; `raise` re-sends it to this thread,
    // delivered once the handler returns (the signal is blocked while it runs).
    unsafe { libc::signal(sig, libc::SIG_DFL) };
    // SAFETY: as above.
    unsafe { libc::raise(sig) };
}

/// Whether a fault at `addr` is the body thread's stack running out: in the guard region below
/// its lowest address, or the page just above it.
fn is_overflow(sig: c_int, addr: usize) -> bool {
    let lo = STACK_LO.load(Ordering::Relaxed);
    let below = GUARD.load(Ordering::Relaxed).max(PAGE);
    matches!(sig, libc::SIGSEGV | libc::SIGBUS) && lo != 0 && addr >= lo.saturating_sub(below) && addr < lo.saturating_add(PAGE)
}

#[cfg(test)]
mod tests {
    use super::{Fault, names_sender};

    #[test]
    fn only_the_codes_that_fill_si_pid_name_a_sender() {
        for code in [libc::SI_USER, libc::SI_TKILL, libc::SI_QUEUE, libc::SI_MESGQ] {
            assert!(names_sender(code), "si_code {code}");
        }
        for code in [libc::SI_TIMER, libc::SI_ASYNCIO, libc::SI_SIGIO, libc::SI_KERNEL, 1, 2] {
            assert!(!names_sender(code), "si_code {code}");
        }
    }

    #[test]
    fn a_fault_record_reads_back_as_written() {
        let f = Fault {
            signal: libc::SIGSEGV,
            code: 1,
            addr: 0x7ffd_0000_0eb8,
            sender: 0,
            stack_lo: 0x7ffd_0000_1000,
            stack_size: 2 << 20,
            overflow: true,
            on_body: true,
        };
        let r = f.to_record();
        assert_eq!(Fault::from_record(&r[1..]), Some(f));
        assert_eq!(Fault::from_record(&r[2..]), None);
    }
}
