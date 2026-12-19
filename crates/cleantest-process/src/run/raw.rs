//! The run process's two system call instructions of its own.
//!
//! ```text
//!   trampoline(nr, args)  one `syscall` instruction the filter allows for any call, by the
//!                         address after it: the simulator's own real calls, armed
//!   raw_gettid()          a second `syscall` instruction, which the filter does not know: a
//!                         `gettid` that always reaches the listener, which reads the thread
//!                         log before it answers, and answers the thread's simulated id
//! ```
//!
//! Neither goes through the C library: its wrappers may cache (glibc answers `gettid` from the
//! thread's descriptor), and a wrapper's instruction is one the filter judges like the
//! program's.

use core::{arch::global_asm, ffi::c_long};

global_asm!(
    ".pushsection .text.cleantest_run_calls,\"ax\",@progbits",
    ".globl cleantest_run_trampoline",
    ".type cleantest_run_trampoline,@function",
    "cleantest_run_trampoline:",
    // The C arguments (rdi, rsi, rdx, rcx, r8, r9, one on the stack) become the kernel's
    // (rax, rdi, rsi, rdx, r10, r8, r9).
    "mov rax, rdi",
    "mov rdi, rsi",
    "mov rsi, rdx",
    "mov rdx, rcx",
    "mov r10, r8",
    "mov r8, r9",
    "mov r9, [rsp + 8]",
    "syscall",
    ".globl cleantest_run_trampoline_after",
    "cleantest_run_trampoline_after:",
    "ret",
    ".size cleantest_run_trampoline, . - cleantest_run_trampoline",
    ".globl cleantest_run_raw_gettid",
    ".type cleantest_run_raw_gettid,@function",
    "cleantest_run_raw_gettid:",
    "mov eax, 186",
    "syscall",
    "ret",
    ".size cleantest_run_raw_gettid, . - cleantest_run_raw_gettid",
    ".popsection",
);

unsafe extern "C" {
    fn cleantest_run_trampoline(nr: c_long, a1: usize, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize) -> c_long;
    safe fn cleantest_run_raw_gettid() -> c_long;
    /// The instruction after the trampoline's `syscall`: never read, only its address taken.
    static cleantest_run_trampoline_after: u8;
}

/// Makes system call `nr` with `args` through the trampoline, and returns the kernel's raw
/// answer (a negative errno on failure).
///
/// # Safety
///
/// As the system call's own contract for these arguments: the kernel does to this process what
/// the call says.
pub unsafe fn trampoline(nr: c_long, args: [usize; 6]) -> c_long {
    let [a1, a2, a3, a4, a5, a6] = args;
    // SAFETY: the routine moves its arguments into the kernel's registers and makes the one
    // call; the call's own contract is the caller's (this fn's `# Safety`).
    unsafe { cleantest_run_trampoline(nr, a1, a2, a3, a4, a5, a6) }
}

/// Returns the address the kernel reports as the instruction pointer of a call made through
/// the trampoline: the one the filter allows.
pub fn trampoline_ip() -> usize {
    (&raw const cleantest_run_trampoline_after).addr()
}

/// Makes a `gettid` the filter always sends to the listener when the trap is armed, and
/// returns its answer: the calling thread's simulated id. Unarmed, the kernel's own thread id.
pub fn raw_gettid() -> i32 {
    i32::try_from(cleantest_run_raw_gettid()).unwrap_or(0)
}
