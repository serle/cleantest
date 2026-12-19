//! Arming the trap: after this, the program reaches the outside world only by ways the run's
//! parent sees.
//!
//! ```text
//!   panic hook          the message to standard error by write(2), and into the ring
//!   fault handler       SIGSEGV, SIGBUS, SIGILL on an alternate stack: answers `cpuid` from the
//!                       ring's leaves and goes on; names any other fault in the ring and ends
//!                       the process
//!   PR_SET_TSC          `rdtsc` and `rdtscp` fault
//!   ARCH_SET_CPUID      `cpuid` faults (where the processor can)
//!   the vDSO            its pages unreadable: a clock read that makes no system call faults
//!   the filter          every system call but the allowed ones goes to the listener
//! ```
//!
//! The order matters: the filter is last, because every step before it is a call the filter
//! would trap.

use core::{
    ffi::{c_int, c_void},
    ptr,
    sync::atomic::{AtomicBool, Ordering},
};
use std::{
    fs, io,
    panic::{self, PanicHookInfo},
    string::String,
};

use super::{
    block::{FAULT_CLAIMED, FAULT_OTHER, FAULT_OVERFLOW, FAULT_RDPRU, FAULT_RDTSC, FAULT_RDTSCP, FAULT_VDSO, FAULT_WHOLE, LEAVES, RunBlock},
    entry::{self, GUARD},
    filter::{self, Instruction, Shape},
    raw,
};
use crate::panic_text;

/// The guard below the entering thread's stack.
pub(super) const GUARD_BYTES: usize = 4096;
/// An alternate stack's size.
pub(super) const ALT_BYTES: usize = 64 << 10;
/// The exit status of a run the fault handler ended (the fault is in the ring).
pub(super) const EXIT_FAULT: c_int = 70;

/// `arch_prctl`'s code for CPUID faulting.
const ARCH_SET_CPUID: usize = 0x1012;

/// Arms the trap for a run whose ring is `block`, and returns the listener's descriptor.
pub(super) fn arm(block: &'static RunBlock) -> io::Result<c_int> {
    let vdso = vdso_span()?;
    if let Some((lo, hi)) = vdso {
        block.state.vdso[0].store(lo as u64, Ordering::Release);
        block.state.vdso[1].store(hi as u64, Ordering::Release);
    }
    panic::set_hook(std::boxed::Box::new(on_panic));
    for signal in [libc::SIGSEGV, libc::SIGBUS, libc::SIGILL] {
        handle(signal)?;
    }
    // SAFETY: `prctl(PR_SET_TSC)` sets one flag of the calling thread, which every thread it
    // starts inherits.
    check(unsafe { libc::prctl(libc::PR_SET_TSC, libc::PR_TSC_SIGSEGV) })?;
    // SAFETY: `arch_prctl(ARCH_SET_CPUID, 0)` sets one flag of the calling thread, inherited
    // likewise; the kernel refuses it on a processor that cannot fault `cpuid`.
    if unsafe { libc::syscall(libc::SYS_arch_prctl, ARCH_SET_CPUID, 0_usize) } != 0 {
        block.state.cpuid_real.store(1, Ordering::Release);
    }
    if let Some((lo, hi)) = vdso {
        // SAFETY: the span is the kernel's own pages in this process, which no Rust reference
        // points into; from here a call into them faults, which is the point.
        check(unsafe { libc::mprotect(ptr::without_provenance_mut(lo), hi - lo, libc::PROT_NONE) })?;
    }
    let program = filter::program(Shape {
        trampoline: raw::trampoline_ip(),
        vdso,
    });
    let fprog = libc::sock_fprog {
        len: u16::try_from(program.len()).map_err(|_| io::Error::other("the filter is longer than a filter may be"))?,
        filter: program.as_ptr().cast::<libc::sock_filter>().cast_mut(),
    };
    const { assert!(size_of::<Instruction>() == size_of::<libc::sock_filter>()) };
    // SAFETY: `prctl(PR_SET_NO_NEW_PRIVS)` sets one flag, which a filter needs.
    check(unsafe { libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) })?;
    // SAFETY: `fprog` points at `program`, which lives past the call and has the kernel's
    // own layout of an instruction (checked above); the kernel copies it.
    let fd = unsafe { libc::syscall(libc::SYS_seccomp, libc::SECCOMP_SET_MODE_FILTER, libc::SECCOMP_FILTER_FLAG_NEW_LISTENER, &raw const fprog) };
    c_int::try_from(fd).ok().filter(|fd| *fd >= 0).ok_or_else(io::Error::last_os_error)
}

/// A C call's zero-or-errno result.
fn check(r: c_int) -> io::Result<()> {
    if r == 0 { Ok(()) } else { Err(io::Error::last_os_error()) }
}

/// Returns the span of the kernel's own pages in this process (the vDSO and its data), or
/// `None` when it has none.
fn vdso_span() -> io::Result<Option<(usize, usize)>> {
    let maps = fs::read_to_string("/proc/self/maps")?;
    let mut span: Option<(usize, usize)> = None;
    for line in maps.lines() {
        let Some(name) = line.split_whitespace().nth(5) else { continue };
        if !matches!(name, "[vdso]" | "[vvar]" | "[vvar_vclock]") {
            continue;
        }
        let range = line.split_whitespace().next().and_then(|r| r.split_once('-'));
        let Some((lo, hi)) = range.and_then(|(lo, hi)| Some((usize::from_str_radix(lo, 16).ok()?, usize::from_str_radix(hi, 16).ok()?))) else {
            return Err(io::Error::other("a line of /proc/self/maps does not read as a mapping"));
        };
        span = Some(span.map_or((lo, hi), |(a, b)| (a.min(lo), b.max(hi))));
    }
    Ok(span)
}

/// Installs the fault handler for `signal`, on the alternate stack.
fn handle(signal: c_int) -> io::Result<()> {
    // SAFETY: a `sigaction` is plain data, valid all zero.
    let mut action: libc::sigaction = unsafe { core::mem::zeroed() };
    action.sa_sigaction = on_fault as unsafe extern "C" fn(c_int, *mut libc::siginfo_t, *mut c_void) as usize;
    action.sa_flags = libc::SA_SIGINFO | libc::SA_ONSTACK;
    // SAFETY: `sigemptyset` initialises the mask it is given.
    unsafe { libc::sigemptyset(&raw mut action.sa_mask) };
    // SAFETY: `action` is initialised and names a handler that is async-signal-safe: it
    // touches atomics, the interrupted context, and makes raw calls.
    check(unsafe { libc::sigaction(signal, &raw const action, ptr::null_mut()) })
}

/// Gives the calling thread the alternate stack at `at` ([`ALT_BYTES`] long), so a fault on a
/// full stack still has somewhere to run its handler.
pub(super) fn alt_stack(at: *mut u8) {
    let stack = libc::stack_t {
        ss_sp: at.cast::<c_void>(),
        ss_flags: 0,
        ss_size: ALT_BYTES,
    };
    // SAFETY: `sigaltstack` reads one live struct; the memory it names is a mapping made for
    // this thread's alternate stack alone, and never unmapped.
    unsafe { libc::sigaltstack(&raw const stack, ptr::null_mut()) };
}

/// Set by the first panic: the ring keeps one.
static PANICKED: AtomicBool = AtomicBool::new(false);

/// The panic hook: the message goes to standard error by `write(2)`, which the filter allows,
/// and into the ring.
fn on_panic(info: &PanicHookInfo<'_>) {
    let message = panic_text(info.payload());
    let text = match info.location() {
        Some(at) => std::format!("panicked at {}:{}:{}:\n{message}\n", at.file(), at.line(), at.column()),
        None => std::format!("panicked:\n{message}\n"),
    };
    write_all(2, &text);
    let Some(block) = entry::block() else { return };
    if !PANICKED.swap(true, Ordering::AcqRel) {
        // SAFETY: the swap above lets one thread of the run process write the area, once, and
        // the parent reads it only after the process has ended.
        unsafe { block.panic.put(text.as_bytes()) };
    }
}

/// Writes `text` to descriptor `fd`, as far as the descriptor takes it.
fn write_all(fd: c_int, text: &String) {
    let mut rest = text.as_bytes();
    while !rest.is_empty() {
        // SAFETY: `write` reads `rest.len()` bytes of a live slice.
        let n = unsafe { libc::write(fd, rest.as_ptr().cast::<c_void>(), rest.len()) };
        let Ok(n) = usize::try_from(n) else { return };
        rest = rest.get(n..).unwrap_or(&[]);
    }
}

/// The fault handler.
///
/// # Safety
///
/// Called by the kernel as a `SA_SIGINFO` handler: `info` and `context` are the signal's own.
unsafe extern "C" fn on_fault(signal: c_int, info: *mut libc::siginfo_t, context: *mut c_void) {
    let Some(block) = entry::block() else { raw_exit() };
    // SAFETY: the kernel's `siginfo_t` for this signal (this fn's `# Safety`).
    let info = unsafe { &*info };
    // SAFETY: a `SA_SIGINFO` handler's third argument is the interrupted `ucontext_t`, which
    // nothing else touches while the handler runs.
    let context = unsafe { &mut *context.cast::<libc::ucontext_t>() };
    let ip = usize::try_from(context.uc_mcontext.gregs[libc::REG_RIP as usize]).unwrap_or(0);
    // SAFETY: a fault's `siginfo_t` carries the address, for each of the three signals.
    let addr = unsafe { info.si_addr() }.addr();
    let in_vdso = |a: usize| {
        let (lo, hi) = (block.state.vdso[0].load(Ordering::Relaxed), block.state.vdso[1].load(Ordering::Relaxed));
        (lo..hi).contains(&(a as u64))
    };
    let kind = if in_vdso(ip) || (info.si_code > 0 && info.si_code != libc::SI_KERNEL && in_vdso(addr)) {
        FAULT_VDSO
    } else if signal == libc::SIGSEGV && info.si_code == libc::SI_KERNEL {
        // A fault the kernel gives no address for: a privileged or disabled instruction,
        // which was fetched and decoded, so its bytes are readable.
        // SAFETY: `ip` is the instruction the processor just decoded: at least its first
        // three bytes are mapped, readable code.
        let bytes = unsafe { ptr::without_provenance::<[u8; 3]>(ip).read_unaligned() };
        match bytes {
            [0x0f, 0xa2, _] => {
                answer_cpuid(block, context);
                return;
            }
            [0x0f, 0x31, _] => FAULT_RDTSC,
            [0x0f, 0x01, 0xf9] => FAULT_RDTSCP,
            [0x0f, 0x01, 0xfc] => FAULT_RDPRU,
            _ => FAULT_OTHER,
        }
    } else if signal == libc::SIGSEGV && (GUARD[0].load(Ordering::Relaxed)..GUARD[1].load(Ordering::Relaxed)).contains(&addr) {
        FAULT_OVERFLOW
    } else {
        FAULT_OTHER
    };
    let record = &block.fault;
    if record.state.compare_exchange(0, FAULT_CLAIMED, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        record.kind.store(kind, Ordering::Relaxed);
        record.signal.store(signal.cast_unsigned(), Ordering::Relaxed);
        record.code.store(info.si_code.cast_unsigned(), Ordering::Relaxed);
        record.addr.store(addr as u64, Ordering::Relaxed);
        record.ip.store(ip as u64, Ordering::Relaxed);
        record.thread.store(0, Ordering::Relaxed);
        record.state.store(FAULT_WHOLE, Ordering::Release);
    }
    raw_exit()
}

/// Ends the process from the fault handler, by the trampoline.
fn raw_exit() -> ! {
    loop {
        // SAFETY: `exit_group` ends the process; it takes one integer.
        unsafe { raw::trampoline(libc::SYS_exit_group, [EXIT_FAULT.cast_unsigned() as usize, 0, 0, 0, 0, 0]) };
    }
}

/// Answers the `cpuid` the interrupted thread was about to run, from the ring's leaves, and
/// steps over the instruction. A leaf the ring does not hold answers zero.
fn answer_cpuid(block: &RunBlock, context: &mut libc::ucontext_t) {
    let regs = &mut context.uc_mcontext.gregs;
    let low = |v: i64| v.cast_unsigned() & 0xffff_ffff;
    let key = low(regs[libc::REG_RAX as usize]) | (low(regs[libc::REG_RCX as usize]) << 32);
    let count = (block.input.leaf_count.load(Ordering::Relaxed) as usize).min(LEAVES);
    let found = block.leaves.iter().take(count).find(|l| l.key.load(Ordering::Relaxed) == key);
    let (ab, cd) = found.map_or((0, 0), |l| (l.ab.load(Ordering::Relaxed), l.cd.load(Ordering::Relaxed)));
    regs[libc::REG_RAX as usize] = (ab & 0xffff_ffff).cast_signed();
    regs[libc::REG_RBX as usize] = (ab >> 32).cast_signed();
    regs[libc::REG_RCX as usize] = (cd & 0xffff_ffff).cast_signed();
    regs[libc::REG_RDX as usize] = (cd >> 32).cast_signed();
    regs[libc::REG_RIP as usize] += 2;
}
