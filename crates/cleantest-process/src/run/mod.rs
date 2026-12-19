//! A run process: the test binary started again, in a process group of its own, to run one
//! body under the trap, where the program reaches the outside world only by ways its parent
//! sees.
//!
//! ```text
//!   test process                                run process (this binary again)
//!   ────────────                                ───────────
//!   Run::start(spec, body)
//!     the ring: body's place, text, seed  ──►   entry, from a constructor, before main
//!     Launch { own_group, fixed_layout }          window reserved, ring mapped at 16 TiB
//!                                                 trap armed: filter, fault handler,
//!     listener  ◄── pidfd_getfd ──────────────    rdtsc, cpuid and the vDSO faulting
//!       serves the identity calls,                the entering thread runs the body
//!       a thread's start inside spawn
//!       any other call: `trap.<name>`,
//!         and the run's group is killed
//!   Outcome  ◄── the ring's end, fault and panic records, or the process's death
//! ```
//!
//! Nothing here schedules: the entry runs one thread, the entering thread, and the body on
//! it. A scheduler is built on the same ring, entry, trap and listener.

pub mod block;
mod entry;
pub mod filter;
mod listener;
mod names;
mod raw;
mod trap;

use core::{sync::atomic::Ordering, time::Duration};
use std::{
    ffi::{OsStr, OsString},
    io,
    os::fd::{AsFd as _, BorrowedFd},
    process::ExitStatus,
    string::String,
    vec::Vec,
};

pub(crate) use entry::{Constructor, anchor, later_constructors, variable};
pub use names::syscall_name;

use crate::{death::Death, launch::Launch, mapped::MappedBlock};
use block::{LAYOUT, LEAVES, MAGIC, RunBlock, SIMULATED_PID, TEXT_BYTES, THREAD_IDS};

/// The variable that tells a start of the binary it is a run: the ring's descriptor and the
/// parent's pid, each eight hexadecimal digits, so the environment is one size in every run.
pub const RUN_VAR: &str = "CLEANTEST_RUN";

/// What a body is given.
#[derive(Clone, Copy, Debug)]
pub struct Given<'a> {
    /// The scenario's text, as the parent put it in the ring.
    pub text: &'a str,
    /// The run's seed.
    pub seed: u64,
}

/// A run's body: a function, named by where it is in the binary. Nothing of the caller's is
/// made in the run process except by calling it.
pub type Body = fn(&Given<'_>) -> String;

/// One CPUID answer of the machine a run is told it is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CpuidLeaf {
    /// The leaf (`eax` on entry).
    pub leaf: u32,
    /// The subleaf (`ecx` on entry).
    pub subleaf: u32,
    /// `eax`, `ebx`, `ecx`, `edx` on return.
    pub registers: [u32; 4],
}

/// One run, stated whole.
#[derive(Clone, Copy, Debug)]
pub struct Run<'a> {
    /// The scenario's text.
    pub text: &'a str,
    /// The seed.
    pub seed: u64,
    /// The run process's whole environment: the scenario's.
    pub env: &'a [(OsString, OsString)],
    /// The entering thread's stack size.
    pub stack: usize,
    /// The CPUID answers; a leaf not listed answers zero.
    pub leaves: &'a [CpuidLeaf],
    /// The run's standard output; `None` is this process's.
    pub stdout: Option<BorrowedFd<'a>>,
    /// The run's standard error; `None` is this process's.
    pub stderr: Option<BorrowedFd<'a>>,
    /// How long the run may take in real time before it is killed.
    pub limit: Duration,
}

impl Default for Run<'_> {
    fn default() -> Self {
        Self {
            text: "",
            seed: 0,
            env: &[],
            stack: 8 << 20,
            leaves: &[],
            stdout: None,
            stderr: None,
            limit: Duration::from_secs(60),
        }
    }
}

/// A call the program made that the trap does not serve.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bypass {
    /// The call's name, `trap.openat`; a number the table lacks reads `trap.syscall_999`.
    pub name: String,
    /// Whether the call would have touched the simulator's window.
    pub window: bool,
    /// The simulated id of the thread that made it, when the thread had registered.
    pub thread: Option<u32>,
}

/// What a fault the trap's handler named was.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind {
    /// The thread's stack ran into its guard.
    StackOverflow,
    /// A use of the vDSO's pages: a clock read that made no system call.
    Vdso,
    /// `rdtsc`.
    Rdtsc,
    /// `rdtscp`.
    Rdtscp,
    /// `rdpru`.
    Rdpru,
    /// A bad access of the program's own.
    Other,
}

/// A fault the trap's handler reported.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TrapFault {
    /// What it was.
    pub kind: FaultKind,
    /// The signal.
    pub signal: i32,
    /// The address that faulted, where the kernel gives one.
    pub addr: usize,
    /// The instruction that faulted.
    pub ip: usize,
}

/// How a run ended.
#[derive(Debug)]
pub enum Outcome {
    /// The body returned this.
    Finished(String),
    /// The body panicked, with this message.
    Panicked(String),
    /// The program made a call the trap does not serve, and the run's group was killed.
    Bypass(Bypass),
    /// The program faulted, and the handler said how.
    Fault(TrapFault),
    /// The program aborted.
    Aborted,
    /// The entry refused to run the body, for this reason.
    Refused(String),
    /// A signal ended the process with no word from the handler.
    Died(Death),
    /// The process exited with this status and left no end in the ring.
    Exited(ExitStatus),
    /// The run outlived its limit and was killed.
    TimedOut,
}

/// A run's end and what the listener saw on the way.
#[derive(Debug)]
pub struct Ended {
    /// How the run ended.
    pub outcome: Outcome,
    /// The run process's pid, which was also its process group.
    pub pid: i32,
    /// How many threads of the program registered.
    pub threads: u32,
}

impl Run<'_> {
    /// Runs `body` in a run process of this binary, on its entering thread, and waits for its
    /// end.
    ///
    /// The calling thread must outlive the run (it does: it waits here): the run process is
    /// killed when the thread that started it ends.
    ///
    /// # Errors
    ///
    /// When the ring cannot be made, the text is longer than the ring holds, the process
    /// cannot be started, or a call on the listener fails.
    pub fn start(&self, body: Body) -> io::Result<Ended> {
        if self.text.len() > TEXT_BYTES || self.leaves.len() > LEAVES {
            return Err(io::Error::other("the scenario's text or its CPUID leaves are more than a run's ring holds"));
        }
        // SAFETY: a `RunBlock` is atomics and byte areas, valid for every bit pattern, and
        // touched only through its atomics and its areas' one-writer rules.
        let (ring, file) = unsafe { MappedBlock::<RunBlock>::create_zeroed_anon(c"cleantest-run") }?;
        let parent = crate::kernel::getpid().cast_unsigned();
        let input = &ring.input;
        input.layout.store(LAYOUT, Ordering::Relaxed);
        input.parent.store(parent, Ordering::Relaxed);
        input.body.store((body as usize).wrapping_sub(anchor()) as u64, Ordering::Relaxed);
        // Naming the entry's slot is also what links the entry into this binary.
        input.entry.store(entry::entry_slot(), Ordering::Relaxed);
        input.seed.store(self.seed, Ordering::Relaxed);
        input.stack.store(self.stack as u64, Ordering::Relaxed);
        input.pid.store(SIMULATED_PID, Ordering::Relaxed);
        input.ppid.store(1, Ordering::Relaxed);
        input.thread_ids.store(THREAD_IDS, Ordering::Relaxed);
        for (slot, leaf) in ring.leaves.iter().zip(self.leaves) {
            let [a, b, c, d] = leaf.registers.map(u64::from);
            slot.key.store(u64::from(leaf.leaf) | (u64::from(leaf.subleaf) << 32), Ordering::Relaxed);
            slot.ab.store(a | (b << 32), Ordering::Relaxed);
            slot.cd.store(c | (d << 32), Ordering::Relaxed);
        }
        input.leaf_count.store(u32::try_from(self.leaves.len()).unwrap_or(0), Ordering::Relaxed);
        // SAFETY: this process is the text's one writer, and the run process does not exist yet.
        unsafe { ring.text.put(self.text.as_bytes()) };
        ring.set_name(0, "main");
        // Last: a ring with its magic is whole.
        input.magic.store(MAGIC, Ordering::Release);

        let fd = file.as_fd();
        let said = std::format!("{:08x}{parent:08x}", std::os::fd::AsRawFd::as_raw_fd(&fd));
        let mut env: Vec<(OsString, OsString)> = self.env.iter().filter(|(k, _)| k != OsStr::new(RUN_VAR)).cloned().collect();
        env.push((RUN_VAR.into(), said.into()));
        let started = Launch {
            env: &env,
            stdout: self.stdout,
            stderr: self.stderr,
            keep: &[fd],
            own_group: true,
            fixed_layout: true,
            ..Launch::default()
        }
        .start()?;
        drop(file);
        listener::attend(&ring, &started, self.limit)
    }
}
