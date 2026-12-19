//! The run's ring: one block of shared memory between the test's process and a run process. The
//! parent makes it, writes the run into it (the body's place, the scenario's text, the seed, the
//! identities the run answers), and maps it wherever the kernel puts it; the run process maps
//! it at the start of the simulator's window, the same address in every run.
//!
//! ```text
//!  16 TiB ┌──────────────────────────────┐
//!         │ input     parent ─► run      │  written before the run process exists, then only read
//!         │ state     run ─► parent      │  futex words: the listener's number, taken, ended
//!         │ thread log                   │  one page: write index, read index, 510 entries
//!         │ names, CPUID leaves          │
//!         │ fault, panic                 │  the trap's records, read once the run has ended
//!         │ text      parent ─► run      │  the scenario's text
//!         │ output    run ─► parent      │  what the body answered
//!         ├──────────────────────────────┤  then the private region, the run's own
//!  81 TiB └──────────────────────────────┘  the rest of the window, reserved
//! ```
//!
//! Every word either process may read while the other writes is an atomic. A byte area has one
//! writer, and is read only when that writer cannot be writing: the input before the run
//! process exists, the records and the output after it has ended. The parent treats every
//! length the run wrote as a number to clamp, and every byte as text to check.

use core::{
    cell::UnsafeCell,
    ptr,
    sync::atomic::{AtomicU32, AtomicU64, Ordering},
};
use std::vec::Vec;

/// The simulator's window: no mapping of the program's may lie in it.
pub const WINDOW_LO: usize = 16 << 40;
/// The window's end.
pub const WINDOW_HI: usize = 81 << 40;
/// Where a run process maps the ring.
pub const RING_AT: usize = WINDOW_LO;
/// The private region's bytes, after the ring.
pub const PRIVATE_BYTES: usize = 1 << 20;
/// The longest scenario text, and the longest output.
pub const TEXT_BYTES: usize = 1 << 20;
/// The first word of every run ring.
pub const MAGIC: u64 = u64::from_le_bytes(*b"ctRUNrg1");
/// The layout this code reads.
pub const LAYOUT: u32 = 1;
/// The simulated pid of the test process, which the entering thread answers as its thread id.
pub const SIMULATED_PID: u32 = 4100;
/// The first id of the program's threads after the entering thread.
pub const THREAD_IDS_FROM: u32 = 1 << 19;
/// How many ids the program's threads have.
pub const THREAD_IDS: u32 = 1 << 19;
/// The first id of the simulator's own threads.
pub const OWN_IDS_FROM: u32 = 3 << 20;
/// How many ids the simulator's own threads have.
pub const OWN_IDS: u32 = 1 << 20;
/// The world names the ring keeps: a thread past them is reported by its id.
pub const NAMES: usize = 64;
/// The CPUID answers the ring keeps.
pub const LEAVES: usize = 256;

/// What the parent writes before the run process exists.
#[repr(C)]
pub struct Input {
    /// [`MAGIC`].
    pub magic: AtomicU64,
    /// [`LAYOUT`].
    pub layout: AtomicU32,
    /// The parent's pid, which the entry checks its `getppid` against.
    pub parent: AtomicU32,
    /// Where the body is: its address less the anchor's, in the one binary both processes run.
    pub body: AtomicU64,
    /// Where the entry's constructor slot is, less the anchor's address.
    pub entry: AtomicU64,
    /// The run's seed.
    pub seed: AtomicU64,
    /// The entering thread's stack size: the scenario's stack limit.
    pub stack: AtomicU64,
    /// The pid the run answers.
    pub pid: AtomicU32,
    /// The parent's pid the run answers.
    pub ppid: AtomicU32,
    /// The real and effective user and group ids the run answers.
    pub ids: [AtomicU32; 4],
    /// How many ids the program's threads have in this run ([`THREAD_IDS`] unless a test narrows it).
    pub thread_ids: AtomicU32,
    /// How many of `leaves` are filled.
    pub leaf_count: AtomicU32,
}

/// What the run process tells the parent while it runs.
#[repr(C)]
pub struct State {
    /// Futex word: the listener's descriptor number in the run process, plus one; zero until armed.
    pub listener: AtomicU32,
    /// Futex word: set by the parent once it holds the listener.
    pub taken: AtomicU32,
    /// The real thread id of the thread inside the simulator's spawn, or zero.
    pub inside_spawn: AtomicU32,
    /// Futex word: how many threads have registered.
    pub registered: AtomicU32,
    /// Futex word: zero while the run lives, then [`ENDED_FINISHED`] or [`ENDED_PANICKED`].
    pub ended: AtomicU32,
    /// Set when the processor has no CPUID faulting, so `cpuid` answers the host's own leaves.
    pub cpuid_real: AtomicU32,
    /// The span of the vDSO's pages in the run process, which the filter guards.
    pub vdso: [AtomicU64; 2],
}

/// The body returned, and its output is in the ring.
pub const ENDED_FINISHED: u32 = 1;
/// The body panicked, and the panic's record is in the ring.
pub const ENDED_PANICKED: u32 = 2;
/// The entry refused to run the body, and its reason is where a panic's record would be.
pub const ENDED_REFUSED: u32 = 3;

/// A thread registered: it is live from here.
pub const TAG_REGISTERED: u32 = 1;
/// A thread reached its exit point.
pub const TAG_ENDED: u32 = 2;
/// A spawn failed before any thread existed: its id is taken by no thread.
pub const TAG_SKIPPED: u32 = 3;
/// A thread of the simulator's own registered.
pub const TAG_OWN: u32 = 4;

/// The entries the thread log holds.
pub const LOG_ENTRIES: usize = 510;

/// The thread log: every start and every end of a thread of the run, in the order they
/// happened, so the listener numbers threads by spawn order whatever the kernel does with
/// thread ids.
///
/// One page: the run's write index, the listener's read index, then the entries, each a tag in
/// its high half and a real thread id in its low half. The run appends (one thread at a time),
/// and the listener reads; a full log is drained by a trapped call, never dropped.
#[repr(C)]
pub struct ThreadLog {
    write: AtomicU64,
    read: AtomicU64,
    entries: [AtomicU64; LOG_ENTRIES],
}

const _: () = assert!(size_of::<ThreadLog>() == 4096);

impl ThreadLog {
    /// Appends one entry, first draining a full log with `drain` (a trapped call, which the
    /// listener answers only after it has read every entry).
    ///
    /// # Safety
    ///
    /// No other append to this log runs at the same time: the caller is the run's one thread
    /// that may append now (the thread holding the run's token, or a new thread whose spawner
    /// waits for its registration).
    pub unsafe fn append(&self, tag: u32, tid: u32, drain: impl Fn()) {
        let entry = (u64::from(tag) << 32) | u64::from(tid);
        let write = self.write.load(Ordering::Relaxed);
        while write.wrapping_sub(self.read.load(Ordering::Acquire)) >= LOG_ENTRIES as u64 {
            drain();
        }
        self.slot(write).store(entry, Ordering::Relaxed);
        // Publishes the entry: the listener reads only below `write`.
        self.write.store(write.wrapping_add(1), Ordering::Release);
    }
    /// Hands every unread entry to `each`, oldest first, as `(tag, thread id)`, and marks them
    /// read. `false` when the indices name more unread entries than the log holds (a run that
    /// wrote past its own rules): nothing is read.
    pub fn drain(&self, mut each: impl FnMut(u32, u32)) -> bool {
        let write = self.write.load(Ordering::Acquire);
        let mut read = self.read.load(Ordering::Relaxed);
        if write.wrapping_sub(read) > LOG_ENTRIES as u64 {
            return false;
        }
        while read != write {
            let entry = self.slot(read).load(Ordering::Relaxed);
            each(u32::try_from(entry >> 32).unwrap_or(0), u32::try_from(entry & 0xffff_ffff).unwrap_or(0));
            read = read.wrapping_add(1);
        }
        self.read.store(read, Ordering::Release);
        true
    }
    /// Returns the entry position `at` names.
    fn slot(&self, at: u64) -> &AtomicU64 {
        let i = usize::try_from(at % LOG_ENTRIES as u64).unwrap_or(0);
        &self.entries[i]
    }
}

/// One CPUID answer: a leaf, a subleaf, and the four registers.
#[repr(C)]
pub struct Leaf {
    /// The leaf in its low half, the subleaf in its high half.
    pub key: AtomicU64,
    /// `eax` in the low half, `ebx` in the high half.
    pub ab: AtomicU64,
    /// `ecx` in the low half, `edx` in the high half.
    pub cd: AtomicU64,
}

/// The fault the trap's handler reports, each field stored before `state` says it is whole.
#[repr(C)]
pub struct FaultRecord {
    /// Zero, then [`FAULT_CLAIMED`] while the handler writes, then [`FAULT_WHOLE`].
    pub state: AtomicU32,
    /// What the handler made of the fault: a `FAULT_*` kind.
    pub kind: AtomicU32,
    /// The signal.
    pub signal: AtomicU32,
    /// Its `si_code`.
    pub code: AtomicU32,
    /// The address that faulted.
    pub addr: AtomicU64,
    /// The instruction that faulted.
    pub ip: AtomicU64,
    /// The faulting thread's place in the names table.
    pub thread: AtomicU32,
    _pad: AtomicU32,
}

/// A handler has claimed the record.
pub const FAULT_CLAIMED: u32 = 1;
/// The record is whole.
pub const FAULT_WHOLE: u32 = 2;
/// A fault the handler has no name for: a bad access of the program's.
pub const FAULT_OTHER: u32 = 0;
/// The thread's stack ran into its guard.
pub const FAULT_OVERFLOW: u32 = 1;
/// A read of the vDSO's pages: a clock read that made no system call.
pub const FAULT_VDSO: u32 = 2;
/// `rdtsc`.
pub const FAULT_RDTSC: u32 = 3;
/// `rdtscp`.
pub const FAULT_RDTSCP: u32 = 4;
/// `rdpru`.
pub const FAULT_RDPRU: u32 = 5;

/// A byte area with one writer: its length, then its bytes.
#[repr(C)]
pub struct Bytes<const N: usize> {
    len: AtomicU32,
    _pad: AtomicU32,
    bytes: UnsafeCell<[u8; N]>,
}

// SAFETY: the bytes are touched only through `put` and `get`, whose contracts keep a write and
// a read of one area apart; the length is an atomic.
unsafe impl<const N: usize> Sync for Bytes<N> {}

impl<const N: usize> Bytes<N> {
    /// Writes `bytes`, cut to the area's size, then publishes their length.
    ///
    /// # Safety
    ///
    /// The caller is the area's one writer, in any process, and no process reads the area
    /// while this runs.
    pub unsafe fn put(&self, bytes: &[u8]) {
        let n = bytes.len().min(N);
        // SAFETY: `n <= N` bytes inside the area, which is live as long as `self`; `bytes` is
        // another allocation; nothing else touches the area now (this fn's `# Safety`).
        unsafe { ptr::copy_nonoverlapping(bytes.as_ptr(), self.bytes.get().cast::<u8>(), n) };
        self.len.store(u32::try_from(n).unwrap_or(0), Ordering::Release);
    }
    /// Returns the area's bytes as its writer left them, the length clamped to the area.
    ///
    /// # Safety
    ///
    /// No process writes the area while this runs: its writer has not started, or has ended.
    pub unsafe fn get(&self) -> Vec<u8> {
        let n = (self.len.load(Ordering::Acquire) as usize).min(N);
        let mut out = alloc::vec![0; n];
        // SAFETY: `n <= N` bytes inside the area; `out` is another allocation of `n` bytes;
        // nothing writes the area now (this fn's `# Safety`).
        unsafe { ptr::copy_nonoverlapping(self.bytes.get().cast::<u8>(), out.as_mut_ptr(), n) };
        out
    }
    /// Returns the area's bytes in place, the length clamped to the area.
    ///
    /// # Safety
    ///
    /// No process writes the area for as long as the slice is used.
    pub unsafe fn as_slice(&self) -> &[u8] {
        let n = (self.len.load(Ordering::Acquire) as usize).min(N);
        // SAFETY: `n <= N` initialised bytes inside the area, which is live as long as `self`
        // and unwritten while the slice lives (this fn's `# Safety`).
        unsafe { core::slice::from_raw_parts(self.bytes.get().cast::<u8>(), n) }
    }
}

/// The ring, as it sits in the mapping. All zero is a ring nobody has written.
#[repr(C, align(4096))]
pub struct RunBlock {
    /// The run, as the parent states it.
    pub input: Input,
    /// What the run process tells the parent while it runs.
    pub state: State,
    /// Every start and end of a thread, in order.
    pub log: Page<ThreadLog>,
    /// The world names of the run's threads by spawn order, 32 bytes each, zero-padded.
    pub names: [[AtomicU64; 4]; NAMES],
    /// The CPUID answers of the declared machine.
    pub leaves: [Leaf; LEAVES],
    /// The fault the trap's handler reported.
    pub fault: FaultRecord,
    /// The directory the run answers `getcwd` with.
    pub cwd: Bytes<1024>,
    /// The panic that ended the run: its message.
    pub panic: Bytes<8192>,
    /// The scenario's text.
    pub text: Bytes<TEXT_BYTES>,
    /// What the body answered.
    pub output: Bytes<TEXT_BYTES>,
}

/// A value on a page of its own.
#[repr(C, align(4096))]
pub struct Page<T>(pub T);

impl RunBlock {
    /// Stores the world name of the thread at `slot` of spawn order, cut to 32 bytes.
    pub fn set_name(&self, slot: usize, name: &str) {
        let Some(words) = self.names.get(slot) else { return };
        let mut padded = [0_u8; 32];
        let n = name.len().min(32);
        padded[..n].copy_from_slice(&name.as_bytes()[..n]);
        for (word, chunk) in words.iter().zip(padded.as_chunks::<8>().0) {
            word.store(u64::from_le_bytes(*chunk), Ordering::Release);
        }
    }
    /// Returns the world name of the thread at `slot` of spawn order, if it has one.
    pub fn name(&self, slot: usize) -> Option<alloc::string::String> {
        let words = self.names.get(slot)?;
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.load(Ordering::Acquire).to_le_bytes()).take_while(|b| *b != 0).collect();
        (!bytes.is_empty()).then(|| alloc::string::String::from_utf8_lossy(&bytes).into_owned())
    }
}
