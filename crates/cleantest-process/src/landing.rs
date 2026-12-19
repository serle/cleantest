//! A fault that ends one thread's doing and not the process: where a thread that faults belongs to
//! something that can end alone, it is made to go on in a function of the caller's instead of at
//! the instruction that faulted.
//!
//! ```text
//!   a bad access ─► the kernel stops the thread ─► the handler, on the alternate stack
//!                                                    │ not wanted: whatever handled it before
//!                                                    ▼ wanted: the saved registers now say
//!   the thread goes on in `land`, below its own stack's live part, and never comes back
//! ```
//!
//! The handler itself only writes two thread-locals and two saved registers, so `land` runs as
//! ordinary code: it may lock and allocate. A thread that ran out of stack has nowhere to land,
//! and its fault goes to the handler before.

use core::{
    cell::Cell,
    ffi::{c_int, c_void},
    mem,
    ptr::{self, NonNull},
};
use std::{io, process, sync::OnceLock, thread_local};

/// The signals that end a process by what it did itself: a bad access, instruction or sum, and
/// `abort`.
const SIGNALS: [c_int; 5] = [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL, libc::SIGFPE, libc::SIGABRT];

/// The bytes below the stack pointer a function may use without moving it (the System V ABI's red
/// zone), and some to spare.
const BELOW: u64 = 256;

/// A signal a thread brought on itself.
#[derive(Clone, Copy, Debug)]
pub struct Fell {
    /// The signal's number.
    pub signal: c_int,
    /// Its `si_code`.
    pub code: c_int,
    /// The address it names, where it names one.
    pub addr: usize,
}

/// What the installer gave.
#[derive(Clone, Copy)]
struct Landing {
    wants: fn(Fell) -> bool,
    land: fn(Fell),
}

static LANDING: OnceLock<Landing> = OnceLock::new();
/// The actions in force before, by their place in [`SIGNALS`].
static BEFORE: OnceLock<[libc::sigaction; SIGNALS.len()]> = OnceLock::new();

thread_local! {
    /// What the thread is landing from: set once, since no thread comes back.
    static FELL: Cell<Option<Fell>> = const { Cell::new(None) };
}

/// Makes each thread whose fault `wants` takes go on in `land`, which ends it. A `land` that
/// returns aborts the process. Only the first call does anything.
///
/// # Errors
///
/// The error of `sigaction`.
///
/// # Safety
///
/// `wants` runs in a signal handler, so it must be async-signal-safe: no allocation, no lock. It
/// answers `true` only where `land` may run in place of the rest of the thread: the thread holds
/// no lock that `land` takes, and nothing relies on the thread's destructors.
pub unsafe fn land_faults(wants: fn(Fell) -> bool, land: fn(Fell)) -> io::Result<()> {
    if LANDING.set(Landing { wants, land }).is_err() {
        return Ok(());
    }
    // SAFETY: an all-zero `sigaction` is valid: the default action, an empty mask, no flags.
    let mut before: [libc::sigaction; SIGNALS.len()] = unsafe { mem::zeroed() };
    for (signal, old) in SIGNALS.into_iter().zip(&mut before) {
        // SAFETY: no new action is given; `old` is writable.
        check(unsafe { libc::sigaction(signal, ptr::null(), old) })?;
    }
    // Recorded before the first handler is in force, which reads it.
    let _ = BEFORE.set(before);
    // SAFETY: as above.
    let mut ours: libc::sigaction = unsafe { mem::zeroed() };
    ours.sa_sigaction = on_fault as *const () as usize;
    ours.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
    for signal in SIGNALS {
        // SAFETY: `ours` is initialised, with a handler of the `SA_SIGINFO` signature that is
        // async-signal-safe as this function's contract asks of `wants`.
        check(unsafe { libc::sigaction(signal, &raw const ours, ptr::null_mut()) })?;
    }
    Ok(())
}

fn check(answer: c_int) -> io::Result<()> {
    if answer == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Whether the thread brought the signal on itself: the CPU raised it, or it is `abort`'s.
fn own_doing(signal: c_int, code: c_int) -> bool {
    if signal == libc::SIGABRT { code == libc::SI_TKILL } else { code > 0 }
}

extern "C" fn on_fault(signal: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
    // SAFETY: the kernel passes a valid `siginfo_t` to a `SA_SIGINFO` handler.
    let about = unsafe { &*info };
    let code = about.si_code;
    if own_doing(signal, code)
        && let Some(landing) = LANDING.get()
        && FELL.get().is_none()
    {
        let addr = if code > 0 {
            // SAFETY: a fault the CPU raised carries `si_addr`.
            unsafe { about.si_addr() }.addr()
        } else {
            0
        };
        let fell = Fell { signal, code, addr };
        // SAFETY: the kernel passes the interrupted thread's `ucontext_t`, the handler's alone.
        let context = unsafe { &mut *context.cast::<libc::ucontext_t>() };
        if (landing.wants)(fell) && redirect(context) {
            FELL.set(Some(fell));
            return;
        }
    }
    pass_on(signal, info, context);
}

/// Makes the interrupted thread go on in [`landed`], as if just called.
#[cfg(target_arch = "x86_64")]
fn redirect(context: &mut libc::ucontext_t) -> bool {
    let registers = &mut context.uc_mcontext.gregs;
    let stack = registers[libc::REG_RSP as usize].cast_unsigned().wrapping_sub(BELOW) & !0xf;
    // At a function's first instruction the stack is 8 bytes off a multiple of 16: the return
    // address, which nothing here reads.
    registers[libc::REG_RSP as usize] = stack.wrapping_sub(8).cast_signed();
    registers[libc::REG_RIP as usize] = (landed as *const () as usize as u64).cast_signed();
    true
}

/// Makes the interrupted thread go on in [`landed`], as if just called.
#[cfg(target_arch = "aarch64")]
fn redirect(context: &mut libc::ucontext_t) -> bool {
    context.uc_mcontext.sp = context.uc_mcontext.sp.wrapping_sub(BELOW) & !0xf;
    context.uc_mcontext.pc = landed as *const () as usize as u64;
    true
}

/// No landing on another CPU: the fault ends the process, as it would have.
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
fn redirect(_context: &mut libc::ucontext_t) -> bool {
    false
}

/// Where a thread that fell goes on. Nothing is above it to return to.
extern "C" fn landed() -> ! {
    if let (Some(fell), Some(landing)) = (FELL.get(), LANDING.get()) {
        (landing.land)(fell);
    }
    process::abort()
}

/// Gives the signal to whatever handled it before.
fn pass_on(signal: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
    let before = SIGNALS.iter().position(|s| *s == signal).and_then(|i| Some(BEFORE.get()?[i]));
    let handler = before.map_or(libc::SIG_DFL, |b| b.sa_sigaction);
    let Some(handler) = NonNull::new(ptr::without_provenance_mut::<c_void>(handler)).filter(|h| h.addr().get() != libc::SIG_IGN) else {
        // SAFETY: the default action is a valid one for any signal.
        unsafe { libc::signal(signal, libc::SIG_DFL) };
        // SAFETY: sends the signal to this thread, which gets it as the handler returns.
        unsafe { libc::raise(signal) };
        return;
    };
    if before.is_some_and(|b| b.sa_flags & libc::SA_SIGINFO != 0) {
        // SAFETY: the action before had `SA_SIGINFO`, so its handler has this signature, and the
        // arguments are the kernel's own.
        let f: extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) = unsafe { mem::transmute(handler) };
        f(signal, info, context);
    } else {
        // SAFETY: without `SA_SIGINFO` a handler takes the number alone.
        let f: extern "C" fn(c_int) = unsafe { mem::transmute(handler) };
        f(signal);
    }
}
