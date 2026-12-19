//! The one death report: what ended a started process, in words: the signal's name and meaning, whether the
//! kernel took the core-dump path, and, from the fault handler's record, a probable stack
//! overflow, the bad access with its address and kind, a fault the kernel gave no address for, or
//! the process that sent the signal.

use core::{ffi::c_int, fmt};
use std::{os::unix::process::ExitStatusExt as _, process::ExitStatus};

use crate::Record;

/// How a signal ended a process: the signal, whether the kernel took the core-dump path, and the
/// fault handler's report, if it made one.
#[derive(Debug)]
pub struct Death {
    signal: c_int,
    core: bool,
    fault: Option<Fault>,
}

impl Death {
    /// The death `status` records, with the fault the handler reported for the same signal;
    /// `None` when no signal ended the process.
    pub fn of(status: ExitStatus, fault: Option<Fault>) -> Option<Self> {
        let signal = status.signal()?;
        Some(Self {
            signal,
            core: status.core_dumped(),
            fault: fault.filter(|f| f.signal == signal),
        })
    }
}

impl fmt::Display for Death {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = SignalName(self.signal);
        let code = |x: Fault| SiCode(self.signal, x.code);
        let thread = |x: Fault| if x.on_body { "" } else { " not on the body's thread" };
        match self.fault {
            Some(x) if names_sender(x.code) => write!(f, "was sent {name} by process {} ({}): ", x.sender, code(x))?,
            Some(x) if x.code <= 0 => write!(f, "was sent {name} ({}): ", code(x))?,
            // A wild write into the guard region reads the same as the stack running into it.
            Some(x) if x.overflow => write!(f, "probably overflowed its stack ({name} at {:#x}, {} stack): ", x.addr, Size(x.stack_size))?,
            Some(x) if x.code == libc::SI_KERNEL => write!(f, "made {}, at an address the kernel does not give{} (SI_KERNEL): ", unplaced(self.signal), thread(x))?,
            Some(x) => write!(f, "made {} at {:#x}{} ({}): ", access(self.signal), x.addr, thread(x), code(x))?,
            None => {}
        }
        write!(f, "killed by {name} ({})", meaning(self.signal))?;
        if self.core {
            // A piped `core_pattern` (apport, systemd-coredump) sets this even when `RLIMIT_CORE`
            // is 0, so it says only which path the kernel took, not that a file was written.
            f.write_str(", and the kernel took the core-dump path")?;
        }
        Ok(())
    }
}

/// A size in the largest whole unit: `2 MiB`, `512 KiB`.
struct Size(usize);

impl fmt::Display for Size {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            n if n >= 1 << 20 && n % (1 << 20) == 0 => write!(f, "{} MiB", n >> 20),
            n if n >= 1 << 10 => write!(f, "{} KiB", n >> 10),
            n => write!(f, "{n} bytes"),
        }
    }
}

/// What a faulting signal says was attempted.
fn access(signal: c_int) -> &'static str {
    match signal {
        libc::SIGSEGV => "an invalid memory access",
        libc::SIGBUS => "a bad memory access",
        libc::SIGILL => "an illegal instruction",
        libc::SIGFPE => "an arithmetic fault",
        _ => "a fault",
    }
}

/// What a fault the kernel raised without an address (`SI_KERNEL`) was.
fn unplaced(signal: c_int) -> &'static str {
    match signal {
        libc::SIGSEGV => "a general-protection fault (such as an access through a non-canonical address)",
        _ => access(signal),
    }
}

/// A signal's name: `SIGSEGV`, `SIGRTMIN+3`, or its number.
pub struct SignalName(pub c_int);

impl fmt::Display for SignalName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self.0 {
            libc::SIGHUP => "SIGHUP",
            libc::SIGINT => "SIGINT",
            libc::SIGQUIT => "SIGQUIT",
            libc::SIGILL => "SIGILL",
            libc::SIGTRAP => "SIGTRAP",
            libc::SIGABRT => "SIGABRT",
            libc::SIGBUS => "SIGBUS",
            libc::SIGFPE => "SIGFPE",
            libc::SIGKILL => "SIGKILL",
            libc::SIGUSR1 => "SIGUSR1",
            libc::SIGSEGV => "SIGSEGV",
            libc::SIGUSR2 => "SIGUSR2",
            libc::SIGPIPE => "SIGPIPE",
            libc::SIGALRM => "SIGALRM",
            libc::SIGTERM => "SIGTERM",
            libc::SIGXCPU => "SIGXCPU",
            libc::SIGXFSZ => "SIGXFSZ",
            libc::SIGSYS => "SIGSYS",
            n if (libc::SIGRTMIN()..=libc::SIGRTMAX()).contains(&n) => return write!(f, "SIGRTMIN+{}", n - libc::SIGRTMIN()),
            n => return write!(f, "signal {n}"),
        };
        f.write_str(name)
    }
}

/// What a signal usually means when it ends a test.
fn meaning(signal: c_int) -> &'static str {
    match signal {
        libc::SIGSEGV => "invalid memory access",
        libc::SIGBUS => "bad memory access: a misaligned address, or a mapping past the end of its file",
        libc::SIGILL => "illegal instruction: often a trap the compiler placed, or code built for another CPU",
        libc::SIGFPE => "arithmetic fault, such as an integer division by zero",
        libc::SIGABRT => "abort: a failed C assertion, a panic while panicking, or std's stack-overflow handler after it printed \"has overflowed its stack\"",
        libc::SIGKILL => "killed from outside: another process, a timeout, or the OOM killer",
        libc::SIGTERM => "asked to terminate by another process",
        libc::SIGINT => "interrupted, as by Ctrl-C",
        libc::SIGQUIT => "quit, as by Ctrl-\\",
        libc::SIGHUP => "its terminal or controlling process went away",
        libc::SIGPIPE => "wrote to a pipe or socket nobody reads (Rust ignores it, so the body restored it)",
        libc::SIGTRAP => "a breakpoint or trap instruction",
        libc::SIGSYS => "a bad system call, often refused by a seccomp filter",
        libc::SIGXCPU => "its CPU time limit ran out",
        libc::SIGXFSZ => "its file size limit was passed",
        libc::SIGALRM => "an alarm timer nobody handled",
        libc::SIGUSR1 | libc::SIGUSR2 => "a user signal nobody handled",
        _ => "see signal(7)",
    }
}

/// A fault's `si_code` for its signal: its name and meaning.
struct SiCode(c_int, c_int);

impl fmt::Display for SiCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (name, what) = match (self.0, self.1) {
            (_, libc::SI_USER) => ("SI_USER", "sent with kill"),
            (_, libc::SI_TKILL) => ("SI_TKILL", "sent with tgkill or raise"),
            (_, libc::SI_QUEUE) => ("SI_QUEUE", "sent with sigqueue"),
            (_, libc::SI_MESGQ) => ("SI_MESGQ", "sent by a message queue's notification"),
            (_, libc::SI_TIMER) => ("SI_TIMER", "a POSIX timer expired"),
            (_, c) if c < 0 => return write!(f, "si_code {c}: sent, not raised by the CPU"),
            (libc::SIGSEGV, 1) => ("SEGV_MAPERR", "nothing is mapped there"),
            (libc::SIGSEGV, 2) => ("SEGV_ACCERR", "mapped, but not with that access"),
            (libc::SIGSEGV, 3) => ("SEGV_BNDERR", "outside the bounds checked"),
            (libc::SIGSEGV, 4) => ("SEGV_PKUERR", "a protection key denies it"),
            (libc::SIGBUS, 1) => ("BUS_ADRALN", "a misaligned address"),
            (libc::SIGBUS, 2) => ("BUS_ADRERR", "no physical address: past the end of a file mapping"),
            (libc::SIGBUS, 3) => ("BUS_OBJERR", "a hardware error on the object"),
            (libc::SIGBUS, 4) => ("BUS_MCEERR_AR", "a memory error, consumed"),
            (libc::SIGBUS, 5) => ("BUS_MCEERR_AO", "a memory error, found ahead of use"),
            (libc::SIGILL, 1) => ("ILL_ILLOPC", "an illegal opcode"),
            (libc::SIGILL, 2) => ("ILL_ILLOPN", "an illegal operand"),
            (libc::SIGILL, 3) => ("ILL_ILLADR", "an illegal addressing mode"),
            (libc::SIGILL, 4) => ("ILL_ILLTRP", "an illegal trap"),
            (libc::SIGILL, 5) => ("ILL_PRVOPC", "a privileged opcode"),
            (libc::SIGILL, 6) => ("ILL_PRVREG", "a privileged register"),
            (libc::SIGILL, 7) => ("ILL_COPROC", "a coprocessor error"),
            (libc::SIGILL, 8) => ("ILL_BADSTK", "an internal stack error"),
            (libc::SIGFPE, 1) => ("FPE_INTDIV", "an integer divided by zero"),
            (libc::SIGFPE, 2) => ("FPE_INTOVF", "an integer overflow"),
            (libc::SIGFPE, 3) => ("FPE_FLTDIV", "a floating-point division by zero"),
            (libc::SIGFPE, 4) => ("FPE_FLTOVF", "a floating-point overflow"),
            (libc::SIGFPE, 5) => ("FPE_FLTUND", "a floating-point underflow"),
            (libc::SIGFPE, 6) => ("FPE_FLTRES", "an inexact floating-point result"),
            (libc::SIGFPE, 7) => ("FPE_FLTINV", "an invalid floating-point operation"),
            (libc::SIGFPE, 8) => ("FPE_FLTSUB", "a subscript out of range"),
            (_, c) => return write!(f, "si_code {c}"),
        };
        write!(f, "{name}: {what}")
    }
}

#[cfg(test)]
mod tests {
    use std::{format, os::unix::process::ExitStatusExt as _, process::ExitStatus, string::ToString as _};

    use super::{Death, Fault};

    fn fault(signal: i32, code: i32, addr: usize, overflow: bool) -> Fault {
        Fault {
            signal,
            code,
            addr,
            sender: 0,
            stack_lo: 0x7ffd_0000_1000,
            stack_size: 2 << 20,
            overflow,
            on_body: true,
        }
    }

    #[test]
    fn each_death_reads_as_its_signal_its_meaning_and_its_fault() {
        let said = |raw: i32, f: Option<Fault>| Death::of(ExitStatus::from_raw(raw), f).expect("a signal").to_string();
        assert_eq!(
            said(libc::SIGSEGV | 0x80, Some(fault(libc::SIGSEGV, 1, 0x7ffd_0000_0eb8, true))),
            "probably overflowed its stack (SIGSEGV at 0x7ffd00000eb8, 2 MiB stack): killed by SIGSEGV (invalid memory access), and the kernel took the core-dump path"
        );
        assert_eq!(
            said(libc::SIGSEGV, Some(fault(libc::SIGSEGV, 1, 0x10, false))),
            "made an invalid memory access at 0x10 (SEGV_MAPERR: nothing is mapped there): killed by SIGSEGV (invalid memory access)"
        );
        assert_eq!(
            said(libc::SIGSEGV, Some(fault(libc::SIGSEGV, libc::SI_KERNEL, 0, false))),
            "made a general-protection fault (such as an access through a non-canonical address), at an address the kernel does not give (SI_KERNEL): killed by SIGSEGV (invalid memory access)"
        );
        let sent = |code| Fault {
            sender: 4242,
            ..fault(libc::SIGSEGV, code, 0, false)
        };
        assert_eq!(
            said(libc::SIGSEGV, Some(sent(libc::SI_TKILL))),
            "was sent SIGSEGV by process 4242 (SI_TKILL: sent with tgkill or raise): killed by SIGSEGV (invalid memory access)"
        );
        assert!(said(libc::SIGSEGV, Some(sent(libc::SI_USER))).starts_with("was sent SIGSEGV by process 4242 (SI_USER: sent with kill): "));
        assert!(said(libc::SIGSEGV, Some(sent(libc::SI_QUEUE))).starts_with("was sent SIGSEGV by process 4242 (SI_QUEUE: sent with sigqueue): "));
        assert_eq!(
            said(libc::SIGSEGV, Some(fault(libc::SIGSEGV, libc::SI_TIMER, 0, false))),
            "was sent SIGSEGV (SI_TIMER: a POSIX timer expired): killed by SIGSEGV (invalid memory access)"
        );
        let asyncio = format!("was sent SIGSEGV (si_code {}: sent, not raised by the CPU): ", libc::SI_ASYNCIO);
        assert!(said(libc::SIGSEGV, Some(fault(libc::SIGSEGV, libc::SI_ASYNCIO, 0, false))).starts_with(&asyncio));
        assert_eq!(
            said(
                libc::SIGSEGV,
                Some(Fault {
                    on_body: false,
                    ..fault(libc::SIGSEGV, 1, 0x10, false)
                })
            ),
            "made an invalid memory access at 0x10 not on the body's thread (SEGV_MAPERR: nothing is mapped there): killed by SIGSEGV (invalid memory access)"
        );
        assert_eq!(said(libc::SIGKILL, None), "killed by SIGKILL (killed from outside: another process, a timeout, or the OOM killer)");
        assert!(said(libc::SIGABRT, None).contains("has overflowed its stack"));
        assert_eq!(
            said(libc::SIGKILL, Some(fault(libc::SIGSEGV, 1, 0x10, false))),
            said(libc::SIGKILL, None),
            "a fault of another signal is not this death's"
        );
        assert!(Death::of(ExitStatus::from_raw(3 << 8), None).is_none());
    }
}

/// Whether a signal of `si_code` `code` carries its sender's PID in `si_pid`: one sent by `kill`,
/// `tgkill`, `sigqueue` or a message queue's notification. A timer's (`SI_TIMER`) holds the
/// timer's id there instead.
pub const fn names_sender(code: c_int) -> bool {
    matches!(code, libc::SI_USER | libc::SI_TKILL | libc::SI_QUEUE | libc::SI_MESGQ)
}

/// One fault, as the handler reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Fault {
    /// The signal.
    pub signal: c_int,
    /// Its `si_code`: what kind of fault.
    pub code: c_int,
    /// Its `si_addr`: the address that faulted (for `SIGILL` and `SIGFPE`, the instruction's);
    /// zero when the kernel gives none (`SI_KERNEL`) or a process sent the signal.
    pub addr: usize,
    /// The PID that sent the signal, when its `si_code` names one ([`names_sender`]); else zero.
    pub sender: c_int,
    /// The body thread's stack: its lowest address.
    pub stack_lo: usize,
    /// The body thread's stack: its size.
    pub stack_size: usize,
    /// The fault was the body thread's stack running out.
    pub overflow: bool,
    /// The fault was on the body's thread, not one it started.
    pub on_body: bool,
}

impl Fault {
    /// A record's bytes after its kind: signal, code, address, sender, stack low, stack size,
    /// flags.
    const BYTES: usize = 4 + 4 + 8 + 4 + 8 + 8 + 1;

    /// The fixed-size ring record, its kind first; no allocation.
    pub fn to_record(self) -> [u8; 1 + Self::BYTES] {
        let mut r = [0; 1 + Self::BYTES];
        r[0] = Record::Fault as u8;
        r[1..5].copy_from_slice(&self.signal.to_le_bytes());
        r[5..9].copy_from_slice(&self.code.to_le_bytes());
        r[9..17].copy_from_slice(&(self.addr as u64).to_le_bytes());
        r[17..21].copy_from_slice(&self.sender.to_le_bytes());
        r[21..29].copy_from_slice(&(self.stack_lo as u64).to_le_bytes());
        r[29..37].copy_from_slice(&(self.stack_size as u64).to_le_bytes());
        r[37] = u8::from(self.overflow) | (u8::from(self.on_body) << 1);
        r
    }
    /// Reads a record's bytes after its kind; `None` for any other length.
    pub fn from_record(body: &[u8]) -> Option<Self> {
        let b: &[u8; Self::BYTES] = body.try_into().ok()?;
        let word = |at: usize| usize::try_from(u64::from_le_bytes(b[at..at + 8].try_into().ok()?)).ok();
        Some(Self {
            signal: c_int::from_le_bytes(b[0..4].try_into().ok()?),
            code: c_int::from_le_bytes(b[4..8].try_into().ok()?),
            addr: word(8)?,
            sender: c_int::from_le_bytes(b[16..20].try_into().ok()?),
            stack_lo: word(20)?,
            stack_size: word(28)?,
            overflow: b[36] & 1 != 0,
            on_body: b[36] & 2 != 0,
        })
    }
}
