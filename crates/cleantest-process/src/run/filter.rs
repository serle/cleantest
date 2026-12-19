//! The trap's filter: the classic BPF program the run process installs once, on its first
//! thread, which every thread it starts inherits.
//!
//! ```text
//!   another architecture, or an x32 number          ─► the process is killed
//!   the call came from the trampoline's instruction ─► allowed
//!   a call that brings nothing in from outside      ─► allowed
//!     (brk, exit, the signal mask, close, write to 1 and 2, futex wakes and untimed waits,
//!      an anonymous mmap, PR_SET_NAME, glibc's own signals)
//!   a fixed map, unmap, protect, advise or remap
//!     that touches the simulator's window           ─► the listener, which reports it
//!     that touches the vDSO's pages                 ─► ENOTRECOVERABLE
//!   every other call                                ─► the listener
//! ```
//!
//! A filter reads the call's number, its instruction pointer and its six arguments as 32-bit
//! halves, and has two registers and a few words of scratch. A range check is therefore done
//! half by half, with the carry of the low halves.

use std::vec::Vec;

use super::block::{WINDOW_HI, WINDOW_LO};

/// One instruction of the program, as the kernel reads it.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Instruction {
    code: u16,
    jt: u8,
    jf: u8,
    k: u32,
}

/// What the filter answers for a call.
const ALLOW: u32 = 0x7fff_0000;
const NOTIFY: u32 = 0x7fc0_0000;
const KILL: u32 = 0x8000_0000;
/// `SECCOMP_RET_ERRNO` with `ENOTRECOVERABLE`, which no kernel path answers for a memory call.
const REFUSE: u32 = 0x0005_0000 | 131;

/// `AUDIT_ARCH_X86_64`.
const ARCH: u32 = 0xc000_003e;
/// The bit every x32 number carries.
const X32: u32 = 0x4000_0000;

/// Where `seccomp_data` keeps the number, the architecture, the instruction pointer and the
/// arguments.
const AT_NR: u32 = 0;
const AT_ARCH: u32 = 4;
const AT_IP: u32 = 8;
const fn at_arg(i: u32) -> u32 {
    16 + 8 * i
}

/// The operations the program uses.
const LD_ABS: u16 = 0x20;
const LD_IMM: u16 = 0x00;
const LD_MEM: u16 = 0x60;
const ST: u16 = 0x02;
const TAX: u16 = 0x07;
const ADD_X: u16 = 0x0c;
const AND_K: u16 = 0x54;
const JA: u16 = 0x05;
const JEQ: u16 = 0x15;
const JGT: u16 = 0x25;
const JGE: u16 = 0x35;
const JSET: u16 = 0x45;
const JGE_X: u16 = 0x3d;
const RET: u16 = 0x06;

/// A place in the program a jump names before its position is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Label(usize);

/// One step of the program while it is written.
#[derive(Clone, Copy, Debug)]
enum Step {
    /// An instruction with nothing to resolve.
    Plain(Instruction),
    /// "If the test holds, go to the label": the test, then a long jump the test skips when it
    /// fails, so the label may be any distance away.
    If(u16, u32, Label),
    /// Go to the label.
    Goto(Label),
    /// The label's place.
    Here(Label),
}

/// The program while it is written.
#[derive(Default)]
struct Writer {
    steps: Vec<Step>,
    labels: usize,
}

impl Writer {
    fn label(&mut self) -> Label {
        self.labels += 1;
        Label(self.labels - 1)
    }
    fn plain(&mut self, code: u16, k: u32) {
        self.steps.push(Step::Plain(Instruction { code, jt: 0, jf: 0, k }));
    }
    fn load(&mut self, at: u32) {
        self.plain(LD_ABS, at);
    }
    fn when(&mut self, test: u16, k: u32, to: Label) {
        self.steps.push(Step::If(test, k, to));
    }
    fn goto(&mut self, to: Label) {
        self.steps.push(Step::Goto(to));
    }
    fn here(&mut self, l: Label) {
        self.steps.push(Step::Here(l));
    }
    fn ret(&mut self, answer: u32) {
        self.plain(RET, answer);
    }
    /// Jumps to `hit` when `[arg(addr), arg(addr) + arg(len))` overlaps `[lo, hi)`; falls
    /// through when it does not, or when either argument is past the 47-bit address space
    /// (the kernel refuses such a call, and the sum of two smaller numbers cannot wrap).
    fn overlap(&mut self, addr: u32, len: u32, lo: u64, hi: u64, hit: Label) {
        let (lo_low, lo_high) = halves(lo);
        let (hi_low, hi_high) = halves(hi);
        let out = self.label();
        let carry = self.label();
        let summed = self.label();
        let end_test = self.label();
        self.load(at_arg(addr) + 4);
        self.when(JGE, 0x8000, out);
        self.load(at_arg(len) + 4);
        self.when(JGE, 0x8000, out);
        // The end's low half into M[0], and the carry of the low halves into M[2].
        self.load(at_arg(addr));
        self.plain(TAX, 0);
        self.load(at_arg(len));
        self.plain(ADD_X, 0);
        self.plain(ST, 0);
        // The sum is below the first operand exactly when it wrapped.
        self.steps.push(Step::Plain(Instruction { code: JGE_X, jt: 0, jf: 1, k: 0 }));
        self.goto(carry);
        self.plain(LD_IMM, 1);
        self.goto(summed);
        self.here(carry);
        self.plain(LD_IMM, 0);
        self.here(summed);
        self.plain(ST, 2);
        // The end's high half into M[1].
        self.load(at_arg(addr) + 4);
        self.plain(TAX, 0);
        self.load(at_arg(len) + 4);
        self.plain(ADD_X, 0);
        self.plain(TAX, 0);
        self.plain(LD_MEM, 2);
        self.plain(ADD_X, 0);
        self.plain(ST, 1);
        // addr < hi, or there is no overlap.
        self.load(at_arg(addr) + 4);
        self.when(JGT, hi_high, out);
        let below = self.label();
        self.when(JEQ, hi_high, below);
        self.goto(end_test);
        self.here(below);
        self.load(at_arg(addr));
        self.when(JGE, hi_low, out);
        // end > lo, or there is no overlap.
        self.here(end_test);
        self.plain(LD_MEM, 1);
        self.when(JGT, lo_high, hit);
        let level = self.label();
        self.when(JEQ, lo_high, level);
        self.goto(out);
        self.here(level);
        self.plain(LD_MEM, 0);
        self.when(JGT, lo_low, hit);
        self.here(out);
    }
    /// Resolves the labels and returns the program.
    fn finish(self) -> Vec<Instruction> {
        let mut places = alloc::vec![0_usize; self.labels];
        let mut at = 0;
        for step in &self.steps {
            match *step {
                Step::Plain(_) | Step::Goto(_) => at += 1,
                Step::If(..) => at += 2,
                Step::Here(Label(l)) => places[l] = at,
            }
        }
        let mut out = Vec::with_capacity(at);
        let jump = |from: usize, Label(l): Label| Instruction {
            code: JA,
            jt: 0,
            jf: 0,
            k: u32::try_from(places[l] - from - 1).unwrap_or(0),
        };
        for step in self.steps {
            match step {
                Step::Plain(i) => out.push(i),
                Step::If(code, k, to) => {
                    out.push(Instruction { code, jt: 0, jf: 1, k });
                    out.push(jump(out.len(), to));
                }
                Step::Goto(to) => out.push(jump(out.len(), to)),
                Step::Here(_) => {}
            }
        }
        out
    }
}

/// The low and the high half of an address.
const fn halves(v: u64) -> (u32, u32) {
    ((v & 0xffff_ffff) as u32, (v >> 32) as u32)
}

/// A system call's number, as the filter compares it.
fn nr(call: libc::c_long) -> u32 {
    u32::try_from(call).unwrap_or(u32::MAX)
}

/// What the program is written from: the two addresses only the run process knows.
#[derive(Clone, Copy, Debug)]
pub struct Shape {
    /// The address after the trampoline's `syscall` instruction.
    pub trampoline: usize,
    /// The span of the vDSO's pages, or `None` when the process has none.
    pub vdso: Option<(usize, usize)>,
}

/// Writes the filter for a run process of `shape`.
pub fn program(shape: Shape) -> Vec<Instruction> {
    let mut w = Writer::default();
    let allow = w.label();
    let notify = w.label();
    let refuse = w.label();
    let kill = w.label();
    let window = (WINDOW_LO as u64, WINDOW_HI as u64);
    let vdso = shape.vdso.map(|(lo, hi)| (lo as u64, hi as u64));

    w.load(AT_ARCH);
    let native = w.label();
    w.when(JEQ, ARCH, native);
    w.goto(kill);
    w.here(native);
    w.load(AT_NR);
    w.when(JSET, X32, kill);

    // The simulator's own calls: the trampoline's instruction, both halves of its address.
    let (ip_low, ip_high) = halves(shape.trampoline as u64);
    let elsewhere = w.label();
    let high = w.label();
    w.load(AT_IP);
    w.when(JEQ, ip_low, high);
    w.goto(elsewhere);
    w.here(high);
    w.load(AT_IP + 4);
    w.when(JEQ, ip_high, allow);
    w.here(elsewhere);

    w.load(AT_NR);
    for call in [
        libc::SYS_brk,
        libc::SYS_exit,
        libc::SYS_exit_group,
        libc::SYS_rt_sigprocmask,
        libc::SYS_rt_sigreturn,
        libc::SYS_sigaltstack,
        libc::SYS_sched_yield,
        libc::SYS_close,
        libc::SYS_set_robust_list,
        libc::SYS_rseq,
        libc::SYS_membarrier,
    ] {
        w.when(JEQ, nr(call), allow);
    }
    let write = w.label();
    let futex = w.label();
    let mmap = w.label();
    let ranged = w.label();
    let mremap = w.label();
    let prctl = w.label();
    let sigaction = w.label();
    w.when(JEQ, nr(libc::SYS_write), write);
    w.when(JEQ, nr(libc::SYS_writev), write);
    w.when(JEQ, nr(libc::SYS_futex), futex);
    w.when(JEQ, nr(libc::SYS_mmap), mmap);
    for call in [libc::SYS_mprotect, libc::SYS_munmap, libc::SYS_madvise, libc::SYS_pkey_mprotect] {
        w.when(JEQ, nr(call), ranged);
    }
    w.when(JEQ, nr(libc::SYS_mremap), mremap);
    w.when(JEQ, nr(libc::SYS_prctl), prctl);
    w.when(JEQ, nr(libc::SYS_rt_sigaction), sigaction);
    w.goto(notify);

    // write, writev: descriptors 1 and 2 only.
    w.here(write);
    w.load(at_arg(0) + 4);
    let small = w.label();
    w.when(JEQ, 0, small);
    w.goto(notify);
    w.here(small);
    w.load(at_arg(0));
    w.when(JEQ, 1, allow);
    w.when(JEQ, 2, allow);
    w.goto(notify);

    // futex: a wake, or a wait with no timeout (the token's hand-off, and a join).
    w.here(futex);
    w.load(at_arg(1));
    w.plain(AND_K, !(libc::FUTEX_PRIVATE_FLAG | libc::FUTEX_CLOCK_REALTIME).cast_unsigned());
    w.when(JEQ, libc::FUTEX_WAKE.cast_unsigned(), allow);
    w.when(JEQ, libc::FUTEX_WAKE_BITSET.cast_unsigned(), allow);
    let wait = w.label();
    w.when(JEQ, libc::FUTEX_WAIT.cast_unsigned(), wait);
    w.when(JEQ, libc::FUTEX_WAIT_BITSET.cast_unsigned(), wait);
    w.goto(notify);
    w.here(wait);
    w.load(at_arg(3));
    let untimed = w.label();
    w.when(JEQ, 0, untimed);
    w.goto(notify);
    w.here(untimed);
    w.load(at_arg(3) + 4);
    w.when(JEQ, 0, allow);
    w.goto(notify);

    // mmap: a fixed one is range-checked; an anonymous one is allowed.
    w.here(mmap);
    let placed = w.label();
    let fixed = w.label();
    w.load(at_arg(3));
    w.when(JSET, (libc::MAP_FIXED | libc::MAP_FIXED_NOREPLACE).cast_unsigned(), fixed);
    w.goto(placed);
    w.here(fixed);
    w.overlap(0, 1, window.0, window.1, notify);
    if let Some((lo, hi)) = vdso {
        w.overlap(0, 1, lo, hi, refuse);
    }
    w.here(placed);
    w.load(at_arg(3));
    w.when(JSET, libc::MAP_ANONYMOUS.cast_unsigned(), allow);
    w.goto(notify);

    // mprotect, munmap, madvise, pkey_mprotect: (addr, len).
    w.here(ranged);
    w.overlap(0, 1, window.0, window.1, notify);
    if let Some((lo, hi)) = vdso {
        w.overlap(0, 1, lo, hi, refuse);
    }
    w.goto(allow);

    // mremap: the old range, and with MREMAP_FIXED the new one.
    w.here(mremap);
    w.overlap(0, 1, window.0, window.1, notify);
    if let Some((lo, hi)) = vdso {
        w.overlap(0, 1, lo, hi, refuse);
    }
    let moved = w.label();
    w.load(at_arg(3));
    w.when(JSET, libc::MREMAP_FIXED.cast_unsigned(), moved);
    w.goto(allow);
    w.here(moved);
    w.overlap(4, 2, window.0, window.1, notify);
    if let Some((lo, hi)) = vdso {
        w.overlap(4, 2, lo, hi, refuse);
    }
    w.goto(allow);

    // prctl: naming a thread only.
    w.here(prctl);
    w.load(at_arg(0));
    w.when(JEQ, libc::PR_SET_NAME.cast_unsigned(), allow);
    w.goto(notify);

    // rt_sigaction: glibc's two thread signals and SIGPIPE in any form; SIGSEGV and SIGBUS as
    // a query (no new action).
    w.here(sigaction);
    w.load(at_arg(0));
    for signal in [32, 33, libc::SIGPIPE] {
        w.when(JEQ, signal.cast_unsigned(), allow);
    }
    let query = w.label();
    w.when(JEQ, libc::SIGSEGV.cast_unsigned(), query);
    w.when(JEQ, libc::SIGBUS.cast_unsigned(), query);
    w.goto(notify);
    w.here(query);
    w.load(at_arg(1));
    let low_null = w.label();
    w.when(JEQ, 0, low_null);
    w.goto(notify);
    w.here(low_null);
    w.load(at_arg(1) + 4);
    w.when(JEQ, 0, allow);
    w.goto(notify);

    w.here(allow);
    w.ret(ALLOW);
    w.here(notify);
    w.ret(NOTIFY);
    w.here(refuse);
    w.ret(REFUSE);
    w.here(kill);
    w.ret(KILL);
    w.finish()
}

#[cfg(test)]
pub(crate) mod interpreter {
    //! The filter run in ordinary code, so its answers are tested with no process to arm.

    use super::{ADD_X, ALLOW, AND_K, Instruction, JA, JEQ, JGE, JGE_X, JGT, JSET, KILL, LD_ABS, LD_IMM, LD_MEM, NOTIFY, REFUSE, RET, ST, TAX};

    /// What the filter answered.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(crate) enum Answer {
        Allow,
        Notify,
        Refuse,
        Kill,
    }

    /// A call as the filter sees it.
    #[derive(Clone, Copy, Debug)]
    pub(crate) struct Call {
        pub(crate) nr: u32,
        pub(crate) arch: u32,
        pub(crate) ip: u64,
        pub(crate) args: [u64; 6],
    }

    /// Runs `program` over `call`.
    pub(crate) fn run(program: &[Instruction], call: Call) -> Answer {
        let word = |at: u32| -> u32 {
            let half = |v: u64, high: bool| u32::try_from(if high { v >> 32 } else { v & 0xffff_ffff }).expect("a half fits");
            match at {
                0 => call.nr,
                4 => call.arch,
                8 => half(call.ip, false),
                12 => half(call.ip, true),
                _ => half(call.args[((at - 16) / 8) as usize], (at - 16) % 8 == 4),
            }
        };
        let (mut a, mut x, mut m, mut pc) = (0_u32, 0_u32, [0_u32; 16], 0_usize);
        loop {
            let i = program[pc];
            pc += 1;
            let branch = |taken: bool| if taken { i.jt as usize } else { i.jf as usize };
            match i.code {
                LD_ABS => a = word(i.k),
                LD_IMM => a = i.k,
                LD_MEM => a = m[i.k as usize],
                ST => m[i.k as usize] = a,
                TAX => x = a,
                ADD_X => a = a.wrapping_add(x),
                AND_K => a &= i.k,
                JA => pc += i.k as usize,
                JEQ => pc += branch(a == i.k),
                JGT => pc += branch(a > i.k),
                JGE => pc += branch(a >= i.k),
                JSET => pc += branch(a & i.k != 0),
                JGE_X => pc += branch(a >= x),
                RET => {
                    return match i.k {
                        ALLOW => Answer::Allow,
                        NOTIFY => Answer::Notify,
                        REFUSE => Answer::Refuse,
                        KILL => Answer::Kill,
                        other => panic!("the filter answered {other:#x}"),
                    };
                }
                other => panic!("the filter holds an operation the interpreter does not know: {other:#x}"),
            }
        }
    }
}
