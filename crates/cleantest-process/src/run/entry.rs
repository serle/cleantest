//! A run process's entry: what a start of the test binary does when its environment says it is a
//! run, from a constructor, before `main` and before any thread of the program's exists.
//!
//! ```text
//!   .init_array ─► entry(argc, argv, envp)
//!      no run variable            ─► return: an ordinary start of the binary
//!      the stack limit is not the pinned one ─► set it, and execute this binary again
//!      no core file; refuse a sanitizer's build
//!      reserve the window, map the ring at its start, check its header
//!      run the constructors after this one, with (argc, argv, envp)
//!      one thread only; die with the parent, and check it is still the parent
//!      one malloc arena; a warm-up thread; forget the run variable; SIGPIPE ignored
//!      arm the trap ─► hand the listener to the parent, wait until it holds it
//!      start the entering thread ─► the body
//!      wait, for ever: this thread makes no call after the entering thread exists
//! ```
//!
//! `main` never runs in a run process, and the entry never returns.

use core::{
    ffi::{CStr, c_char, c_int, c_void},
    panic::AssertUnwindSafe,
    ptr::{self, NonNull},
    sync::atomic::{AtomicPtr, AtomicUsize, Ordering},
};
use std::{
    fs, io,
    os::fd::{BorrowedFd, FromRawFd as _, OwnedFd},
    panic,
    string::String,
    thread,
};

use super::{
    Body, Given, RUN_VAR,
    block::{ENDED_FINISHED, ENDED_PANICKED, ENDED_REFUSED, LAYOUT, MAGIC, RING_AT, RunBlock, TAG_ENDED, TAG_REGISTERED, WINDOW_HI, WINDOW_LO},
    raw, trap,
};
use crate::kernel;

/// The real stack limit a run process executes under: it places the kernel's own mappings, so
/// it is one number in every run.
pub(super) const STACK_LIMIT: u64 = 8 << 20;
/// The exit status of a run that refused to start before it had a ring to say why in.
pub(super) const EXIT_REFUSED: c_int = 71;
/// The exit status of a run whose body ended (its end is in the ring).
pub(super) const EXIT_ENDED: c_int = 0;

/// A constructor's signature, as glibc calls it.
pub(crate) type Constructor = unsafe extern "C" fn(c_int, *const *const c_char, *const *const c_char);

/// The entry, among the binary's constructors.
///
/// Deliberately not `#[used]`: a binary that never starts a run links none of this, and one
/// that can start a run names this static (see [`entry_slot`]), which brings the constructor in
/// with it. Not under Miri, which calls a constructor with no arguments and has no kernel to
/// start a run on.
#[cfg(not(miri))]
#[unsafe(link_section = ".init_array")]
static ENTRY: Constructor = entry;

/// Where the entry sits among the binary's constructors, less the anchor: the parent writes it
/// into the ring, so every binary that can start a run holds the entry.
#[cfg(not(miri))]
pub(super) fn entry_slot() -> u64 {
    ((&raw const ENTRY).addr().wrapping_sub(anchor())) as u64
}

/// Returns the address of the entry's slot among the binary's constructors.
fn entry_slot_addr() -> Option<usize> {
    #[cfg(not(miri))]
    return Some((&raw const ENTRY).addr());
    #[cfg(miri)]
    None
}

/// Under Miri no run starts, and the ring's word is zero.
#[cfg(miri)]
pub(super) fn entry_slot() -> u64 {
    0
}

unsafe extern "C" {
    /// The binary's constructors, first and one past the last: the linker's own symbols.
    static __init_array_start: [Option<Constructor>; 0];
    static __init_array_end: [Option<Constructor>; 0];
}

/// The ring of this run process; null in every other process.
static BLOCK: AtomicPtr<RunBlock> = AtomicPtr::new(ptr::null_mut());
/// The guard below the entering thread's stack, `[lo, hi)`.
pub(super) static GUARD: [AtomicUsize; 2] = [AtomicUsize::new(0), AtomicUsize::new(0)];

/// Returns this run process's ring; `None` in a process that is not a run.
pub(super) fn block() -> Option<&'static RunBlock> {
    // SAFETY: the pointer is null or the ring's mapping, which `map_ring` made whole, checked,
    // and never unmaps; the block is shared memory read through atomics.
    unsafe { BLOCK.load(Ordering::Acquire).as_ref() }
}

/// The anchor a body's place is measured from: one static of this crate, at one offset from
/// every function of the binary in every process that runs it. A static, because it has one
/// address; a function may be compiled into a binary more than once.
static ANCHOR: u8 = 0;

/// Returns the anchor's address.
pub(crate) fn anchor() -> usize {
    (&raw const ANCHOR).addr()
}

/// The constructor: an ordinary start returns at once.
///
/// # Safety
///
/// Called by the C library's start-up with the process's own `argv` and `envp`.
unsafe extern "C" fn entry(argc: c_int, argv: *const *const c_char, envp: *const *const c_char) {
    // SAFETY: `envp` is the process's environment (this fn's `# Safety`).
    let Some((fd, parent)) = (unsafe { run_variable(envp) }) else { return };
    // SAFETY: `argv` and `envp` are the process's own, passed on as they came.
    unsafe { run_process(fd, parent, argc, argv, envp) }
}

/// Finds the run variable in `envp` and reads its two fixed-width numbers: the ring's
/// descriptor and the parent's pid.
///
/// # Safety
///
/// `envp` is a null-terminated array of C strings.
unsafe fn run_variable(envp: *const *const c_char) -> Option<(c_int, u32)> {
    // SAFETY: `envp` is a null-terminated array of C strings (this fn's `# Safety`).
    let text = str::from_utf8(unsafe { variable(envp, RUN_VAR) }?).ok()?;
    let (fd, parent) = text.split_at_checked(8)?;
    Some((c_int::from_str_radix(fd, 16).ok()?, u32::from_str_radix(parent, 16).ok()?))
}

/// Returns the value of the variable `name` in `envp`: a constructor reads it there, before the
/// program's own environment can be trusted to be set up.
///
/// # Safety
///
/// `envp` is a null-terminated array of C strings, none changed while the answer is used.
pub(crate) unsafe fn variable<'a>(envp: *const *const c_char, name: &str) -> Option<&'a [u8]> {
    let mut at = envp;
    loop {
        // SAFETY: `at` is inside the array, at or before its null terminator.
        let entry = unsafe { at.read() };
        if entry.is_null() {
            return None;
        }
        // SAFETY: a non-null entry of the environment is a C string.
        let bytes = unsafe { CStr::from_ptr(entry) }.to_bytes();
        if let Some(value) = bytes.strip_prefix(name.as_bytes()).and_then(|rest| rest.strip_prefix(b"=")) {
            return Some(value);
        }
        // SAFETY: the entry was not the terminator, so the next slot is inside the array.
        at = unsafe { at.add(1) };
    }
}

/// Says why the run cannot start, on standard error, and ends the process: for a refusal
/// before the ring is mapped.
fn refuse_early(why: &str) -> ! {
    for part in ["cleantest: a run process cannot start: ", why, "\n"] {
        // SAFETY: `write` reads `part.len()` bytes of a live string.
        unsafe { libc::write(2, part.as_ptr().cast::<c_void>(), part.len()) };
    }
    crate::exit_now(EXIT_REFUSED)
}

/// Says why the run cannot go on, in the ring, and ends the process.
fn refuse(block: &RunBlock, why: &str) -> ! {
    // SAFETY: the run process is the one writer of the panic area, and the parent reads it
    // only after this process has ended.
    unsafe { block.panic.put(why.as_bytes()) };
    block.state.ended.store(ENDED_REFUSED, Ordering::Release);
    crate::exit_now(EXIT_ENDED)
}

/// The run process, from the constructor to the wait that never ends.
///
/// # Safety
///
/// `argv` and `envp` are the process's own, and the process has run nothing of the program's
/// but the constructors before this one.
unsafe fn run_process(fd: c_int, parent: u32, argc: c_int, argv: *const *const c_char, envp: *const *const c_char) -> ! {
    // SAFETY: `argv` and `envp` are the process's own (this fn's `# Safety`).
    unsafe { pin_limits(argv, envp) };
    if let Some(name) = sanitizer() {
        refuse_early(name);
    }
    let block = match map_ring(fd) {
        Ok(b) => b,
        Err(e) => refuse_early(&std::format!("the ring: {e}")),
    };
    if block.input.magic.load(Ordering::Acquire) != MAGIC || block.input.layout.load(Ordering::Acquire) != LAYOUT {
        refuse_early("the ring is not a run's, or is of another layout");
    }
    BLOCK.store(ptr::from_ref(block).cast_mut(), Ordering::Release);
    // SAFETY: the constructors after this one have not run, and nothing else calls them: the
    // entry never returns to the C library's loop.
    unsafe { later_constructors(entry_slot_addr().unwrap_or(0), argc, argv, envp) };
    match fs::read_dir("/proc/self/task").map(Iterator::count) {
        Ok(1) => {}
        Ok(n) => refuse(block, &std::format!("a constructor of the program started a thread: the process has {n} threads before the run began")),
        Err(e) => refuse(block, &std::format!("the process's threads cannot be counted: {e}")),
    }
    // SAFETY: `prctl(PR_SET_PDEATHSIG)` sets one number of the calling process.
    if unsafe { libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL) } != 0 {
        refuse(block, "PR_SET_PDEATHSIG was refused");
    }
    // The parent may have died before the line above took effect: then the signal never comes.
    let said = block.input.parent.load(Ordering::Acquire);
    if said != parent || kernel::getppid().cast_unsigned() != parent {
        crate::kill_self();
    }
    // SAFETY: `mallopt` sets one number of the allocator's.
    unsafe { libc::mallopt(libc::M_ARENA_MAX, 1) };
    let stack = usize::try_from(block.input.stack.load(Ordering::Acquire)).unwrap_or(usize::MAX);
    // A first thread makes the C library's one-time allocations (its stack cache, the thread
    // library's own state) before the trap is armed, and at one place in every run.
    match thread::Builder::new().stack_size(stack).spawn(|| {}) {
        Ok(warm) => drop(warm.join()),
        Err(e) => refuse(block, &std::format!("a thread cannot be started: {e}")),
    }
    let places = match entering_places(stack) {
        Ok(p) => p,
        Err(e) => refuse(block, &std::format!("the entering thread's stack cannot be mapped: {e}")),
    };
    let name = std::ffi::CString::new(RUN_VAR).unwrap_or_default();
    // SAFETY: one thread exists, so nothing reads the environment while it changes.
    unsafe { libc::unsetenv(name.as_ptr()) };
    // SAFETY: `signal` sets one disposition; ignoring `SIGPIPE` is what the Rust runtime does
    // before `main`, which never runs here.
    unsafe { libc::signal(libc::SIGPIPE, libc::SIG_IGN) };

    let listener = match trap::arm(block) {
        Ok(fd) => fd,
        Err(e) => refuse(block, &std::format!("the trap cannot be armed: {e}")),
    };
    // From here every call of this thread is one the filter allows.
    block.state.listener.store(listener.cast_unsigned() + 1, Ordering::Release);
    kernel::futex_wake(&block.state.listener, u32::MAX);
    while block.state.taken.load(Ordering::Acquire) == 0 {
        drop(kernel::futex_wait(&block.state.taken, 0, None));
    }
    // SAFETY: `listener` is the descriptor `seccomp` returned, owned by nothing else, closed
    // once; the parent holds its own copy. By `close` itself: an owned descriptor's drop may
    // first ask the kernel about it, a call the filter traps.
    unsafe { libc::close(listener) };

    block.state.inside_spawn.store(real_tid(), Ordering::Release);
    if let Err(e) = start_entering(places) {
        refuse(block, &std::format!("the entering thread cannot be started: {e}"));
    }
    while block.state.registered.load(Ordering::Acquire) == 0 {
        drop(kernel::futex_wait(&block.state.registered, 0, None));
    }
    block.state.inside_spawn.store(0, Ordering::Release);
    loop {
        // The word stays as it is while this process lives: the wait ends with the process.
        drop(kernel::futex_wait(&block.state.taken, 1, None));
    }
}

/// Sets the limits a run executes under: no core file, and the pinned stack limit, executing
/// the binary again when the limit it was started under was another (the kernel places its
/// mappings by that limit when it executes a program).
///
/// # Safety
///
/// `argv` and `envp` are the process's own.
unsafe fn pin_limits(argv: *const *const c_char, envp: *const *const c_char) {
    let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `setrlimit` reads one live struct.
    unsafe { libc::setrlimit(libc::RLIMIT_CORE, &raw const none) };
    let mut stack = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `getrlimit` writes one live struct.
    if unsafe { libc::getrlimit(libc::RLIMIT_STACK, &raw mut stack) } != 0 {
        refuse_early("the stack limit cannot be read");
    }
    if stack.rlim_cur == STACK_LIMIT {
        return;
    }
    if stack.rlim_max < STACK_LIMIT {
        refuse_early("the hard stack limit is below 8 MiB");
    }
    stack.rlim_cur = STACK_LIMIT;
    // SAFETY: `setrlimit` reads one live struct.
    if unsafe { libc::setrlimit(libc::RLIMIT_STACK, &raw const stack) } != 0 {
        refuse_early("the stack limit cannot be set");
    }
    // SAFETY: the path is a C string, and `argv` and `envp` are the process's own
    // null-terminated arrays; on success nothing of this image runs again.
    unsafe { libc::execve(c"/proc/self/exe".as_ptr(), argv, envp) };
    refuse_early("the binary cannot be executed again under the pinned stack limit");
}

/// Returns the name of a sanitizer whose runtime is linked in: its threads, its shadow
/// mappings and its interceptors are none of them the run's to schedule or to place.
fn sanitizer() -> Option<&'static str> {
    [
        (c"__asan_init", "the binary is built with AddressSanitizer"),
        (c"__tsan_init", "the binary is built with ThreadSanitizer"),
        (c"__msan_init", "the binary is built with MemorySanitizer"),
    ]
    .into_iter()
    // SAFETY: `dlsym` reads a C string and looks a name up; it runs no code of the symbol's.
    .find(|(symbol, _)| !unsafe { libc::dlsym(libc::RTLD_DEFAULT, symbol.as_ptr()) }.is_null())
    .map(|(_, why)| why)
}

/// Reserves the window and maps the ring at its start.
fn map_ring(fd: c_int) -> io::Result<&'static RunBlock> {
    let anon = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | libc::MAP_FIXED_NOREPLACE;
    // SAFETY: `MAP_FIXED_NOREPLACE` replaces nothing: the kernel maps the whole window or
    // refuses.
    let at = unsafe { kernel::mmap(WINDOW_LO, WINDOW_HI - WINDOW_LO, libc::PROT_NONE, anon, None, 0) }?;
    if at.addr().get() != WINDOW_LO {
        return Err(io::Error::other("the window's addresses are taken"));
    }
    // SAFETY: the parent passed this descriptor by number for this process alone; it is
    // open, and owned from here.
    let ring = unsafe { OwnedFd::from_raw_fd(fd) };
    // SAFETY: as above, borrowed for the two calls below.
    let borrowed: BorrowedFd<'_> = unsafe { BorrowedFd::borrow_raw(fd) };
    if kernel::fstat(borrowed)?.len != size_of::<RunBlock>() as u64 {
        return Err(io::Error::other("the ring's file is not a ring's size"));
    }
    // SAFETY: `[RING_AT, RING_AT + size)` lies in the reservation made above, which this
    // function owns and nothing points into.
    let at: NonNull<u8> = unsafe {
        kernel::mmap(
            RING_AT,
            size_of::<RunBlock>(),
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED | libc::MAP_FIXED,
            Some(borrowed),
            0,
        )
    }?;
    drop(ring);
    // SAFETY: the mapping is the block's size, page-aligned (the block's alignment), never
    // unmapped, and a `RunBlock` is valid for every bit pattern: atomics and byte areas.
    Ok(unsafe { at.cast::<RunBlock>().as_ref() })
}

/// Runs the binary's constructors after the one whose slot is at `slot`, as the C library would
/// have.
///
/// # Safety
///
/// Called once, from that constructor, which never returns to the C library's own loop over them;
/// `argv` and `envp` are the process's own.
pub(crate) unsafe fn later_constructors(slot: usize, argc: c_int, argv: *const *const c_char, envp: *const *const c_char) {
    let start = (&raw const __init_array_start).cast::<Option<Constructor>>();
    let end = (&raw const __init_array_end).cast::<Option<Constructor>>();
    // SAFETY: the two symbols bound one array of the binary's.
    let count = usize::try_from(unsafe { end.offset_from(start) }).unwrap_or(0);
    // SAFETY: `count` constructors (or nulls) lie between the two symbols, in memory the
    // loader mapped and nothing writes.
    let all = unsafe { core::slice::from_raw_parts(start, count) };
    // The caller's own place, by its slot's address: the array is made of every constructor's
    // static, this crate's among them.
    let own = slot.checked_sub(start.addr()).map(|bytes| bytes / size_of::<Constructor>()).filter(|i| *i < count);
    for constructor in all.iter().skip(own.map_or(count, |i| i + 1)).flatten() {
        // SAFETY: a constructor of the binary, called once with what the C library gives it.
        unsafe { constructor(argc, argv, envp) };
    }
}

/// The calling thread's real id, by the trampoline: the filter answers every other `gettid`
/// with the simulated one.
pub(super) fn real_tid() -> u32 {
    // SAFETY: `gettid` takes no argument and changes nothing.
    let tid = unsafe { raw::trampoline(libc::SYS_gettid, [0; 6]) };
    u32::try_from(tid).unwrap_or(0)
}

/// The memory the entering thread runs on, mapped by the first thread before the trap is
/// armed: asking the C library for a thread's stack afterwards costs calls the filter traps.
#[derive(Clone, Copy)]
struct Places {
    /// The stack's lowest usable address, above its guard.
    stack: NonNull<u8>,
    /// The stack's size.
    stack_len: usize,
    /// The alternate stack the fault handler runs on.
    alt: NonNull<u8>,
}

/// Maps the entering thread's stack, with a guard below it, and its alternate stack.
fn entering_places(stack_len: usize) -> io::Result<Places> {
    let stack_len = stack_len.next_multiple_of(4096).max(trap::ALT_BYTES);
    let flags = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS;
    // SAFETY: no `MAP_FIXED`: the kernel picks the address.
    let low = unsafe { kernel::mmap(0, trap::GUARD_BYTES + stack_len, libc::PROT_READ | libc::PROT_WRITE, flags | libc::MAP_STACK, None, 0) }?;
    // SAFETY: the guard is the first pages of the mapping made above, which nothing points
    // into yet.
    unsafe { kernel::mprotect(low.as_ptr(), trap::GUARD_BYTES, libc::PROT_NONE) }?;
    // SAFETY: no `MAP_FIXED`: the kernel picks the address.
    let alt = unsafe { kernel::mmap(0, trap::ALT_BYTES, libc::PROT_READ | libc::PROT_WRITE, flags, None, 0) }?;
    GUARD[0].store(low.addr().get(), Ordering::Release);
    GUARD[1].store(low.addr().get() + trap::GUARD_BYTES, Ordering::Release);
    // SAFETY: `GUARD_BYTES` is inside the mapping, whose length is that plus the stack's.
    let stack = unsafe { low.add(trap::GUARD_BYTES) };
    Ok(Places { stack, stack_len, alt })
}

/// Starts the entering thread on `places`.
fn start_entering(places: Places) -> io::Result<()> {
    let check = |r: c_int| if r == 0 { Ok(()) } else { Err(io::Error::from_raw_os_error(r)) };
    let mut attr = core::mem::MaybeUninit::<libc::pthread_attr_t>::uninit();
    // SAFETY: `pthread_attr_init` initialises the struct it is given.
    check(unsafe { libc::pthread_attr_init(attr.as_mut_ptr()) })?;
    // SAFETY: the attributes are initialised; the stack is a live mapping of that size, which
    // only the new thread will use.
    check(unsafe { libc::pthread_attr_setstack(attr.as_mut_ptr(), places.stack.as_ptr().cast::<c_void>(), places.stack_len) })?;
    let mut thread: libc::pthread_t = 0;
    // SAFETY: the attributes are initialised, `entering` has the start routine's signature,
    // and its argument is the alternate stack's address, an integer in a pointer.
    check(unsafe { libc::pthread_create(&raw mut thread, attr.as_ptr(), entering, places.alt.as_ptr().cast::<c_void>()) })
}

/// The entering thread: registers, runs the body, and ends the process with the body's end.
extern "C" fn entering(alt: *mut c_void) -> *mut c_void {
    let Some(block) = block() else { return ptr::null_mut() };
    trap::alt_stack(alt.cast::<u8>());
    let tid = real_tid();
    // SAFETY: the first thread waits for this registration and appends nothing, so this is
    // the one append now.
    unsafe { block.log.0.append(TAG_REGISTERED, tid, drain) };
    block.state.registered.fetch_add(1, Ordering::AcqRel);
    kernel::futex_wake(&block.state.registered, u32::MAX);

    // SAFETY: the parent wrote the text before this process existed and never writes it again.
    let text = unsafe { block.text.as_slice() };
    let given = Given {
        text: str::from_utf8(text).unwrap_or(""),
        seed: block.input.seed.load(Ordering::Acquire),
    };
    let at = anchor().wrapping_add(usize::try_from(block.input.body.load(Ordering::Acquire)).unwrap_or(0));
    // SAFETY: the parent runs this same binary, and wrote the distance from the anchor to a
    // function of type `Body` it was handed by value; one binary keeps one distance between
    // two of its functions in every process, so `at` is that function.
    let body = unsafe { core::mem::transmute::<*const (), Body>(ptr::with_exposed_provenance(at)) };
    let end = panic::catch_unwind(AssertUnwindSafe(|| body(&given)));
    let ended = match end {
        Ok(output) => {
            let output: String = output;
            // SAFETY: the entering thread is the one writer of the output, and the parent
            // reads it only after this process has ended.
            unsafe { block.output.put(output.as_bytes()) };
            ENDED_FINISHED
        }
        Err(_) => ENDED_PANICKED,
    };
    // SAFETY: the body has ended and this is the run's one thread that appends.
    unsafe { block.log.0.append(TAG_ENDED, tid, drain) };
    block.state.ended.store(ended, Ordering::Release);
    crate::exit_now(EXIT_ENDED)
}

/// Has the listener read the thread log: a trapped call it answers only after it has.
fn drain() {
    raw::raw_gettid();
}
