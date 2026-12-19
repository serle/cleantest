//! The conformance suite's process, descriptor, scheduling, wait and fork-guard doors,
//! dual: each case is one generic check, run as one test on `Host` (`_on_host`) and one on a test
//! world (`_on_sim`). The model's machine is the default one (root, every capability, CPUs 0-3), so a
//! case states what holds on both: an answer's shape, a set-then-get round trip, an identity's
//! consistency.

use std::{
    cmp::Ordering,
    ffi::{c_int, c_void},
    io::{self, ErrorKind},
    num::{NonZeroU64, NonZeroUsize},
    os::fd::{AsFd, BorrowedFd},
    panic::{AssertUnwindSafe, catch_unwind},
    ptr,
    sync::atomic::{self, AtomicU32, AtomicU64},
    thread,
};

use cleantest_contract::{SimWorld, isolated_test};
use worldports::{
    AccessMode, AsDescriptor, ChildSafe, EventfdFlags, FileHandle, ForkGuard, ForkGuardOf, Forked, Interest, MapFlags, MemfdFlags, OpenOptions, PollEntry, Prot, Rlimit, RlimitResource, SchedPolicy,
    Signal, Timestamp, WaitEnd, Watched, World, prelude::*,
};
use worldports_host::Host;

use crate::support::{RealDescriptors, expect, shape};

const PAGE: usize = 4096;

/// Identities: a PID, its parent, a thread id, a pidfd of itself, a null signal to itself.
///
/// Doors: `os.getpid`, `os.getppid`, `os.gettid`, `os.pidfd_open`, `signals.kill`, `os.geteuid`, `os.getuid`, `os.uname`.
fn identity<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let me = os.getpid();
    vec![
        format!("main thread is the process {}", os.gettid().as_raw() == me.as_raw()),
        format!("parent differs {}", os.getppid() != me),
        format!("pidfd {}", shape(&os.pidfd_open(me))),
        format!("signal 0 {}", shape(&w.signals().kill(me, Signal::from_raw(0)))),
        format!("uid and euid agree {}", os.getuid() == os.geteuid()),
        format!("uname Linux {:?}", os.uname().map(|u| u.sysname)),
    ]
}

/// What every world answers to [`identity`].
const IDENTITY: &[&str] = &[
    "main thread is the process false",
    "parent differs true",
    "pidfd ok",
    "signal 0 ok",
    "uid and euid agree true",
    "uname Linux Ok(\"Linux\")",
];

#[test]
#[cfg_attr(miri, ignore = "real process calls")]
fn identity_on_host() {
    // A test thread is not the main thread: the case runs on a fresh one whose own tid it checks.
    expect(&thread::spawn(|| identity(&Host)).join().expect("a thread")).eq(IDENTITY);
}

#[test]
#[cfg_attr(miri, ignore = "real process calls")]
fn identity_on_sim() {
    expect(&thread::spawn(|| identity(&SimWorld::new())).join().expect("a thread")).eq(IDENTITY);
}

/// Descriptors: a memfd duplicated both ways, its flags, `kcmp` of the copies, a close.
///
/// Doors: `os.dup`, `os.dup_cloexec`, `os.fcntl_getfd`, `os.fcntl_getfl`, `os.kcmp_file`.
fn descriptors<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let fd = os.memfd_create(c"fds", MemfdFlags::CLOEXEC).expect("memfd_create");
    let a = os.dup(&fd).expect("dup");
    let b = os.dup_cloexec(&fd).expect("dup_cloexec");
    vec![
        format!("dup keeps no cloexec {:?}", os.fcntl_getfd(&a).map(|f| f & libc::FD_CLOEXEC)),
        format!("dup_cloexec sets it {:?}", os.fcntl_getfd(&b).map(|f| f & libc::FD_CLOEXEC)),
        format!("access mode {:?}", os.fcntl_getfl(&a).map(|f| f.access() == AccessMode::ReadWrite)),
        format!("same file {:?}", os.kcmp_file(&a, &b).map(|o| o == Ordering::Equal)),
    ]
}

/// What every world answers to [`descriptors`].
const DESCRIPTORS: &[&str] = &["dup keeps no cloexec Ok(0)", "dup_cloexec sets it Ok(1)", "access mode Ok(true)", "same file Ok(true)"];

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn descriptors_on_host() {
    expect(&descriptors(&Host)).eq(DESCRIPTORS);
}

#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn descriptors_on_sim() {
    expect(&descriptors(&SimWorld::new())).eq(DESCRIPTORS);
}

/// Limits, capabilities and per-thread knobs: set-then-get round trips that hold on any host.
///
/// Doors: `os.getrlimit`, `os.setrlimit`, `os.capget`, `os.prctl_set_memory_merge`, `os.prctl_get_memory_merge`, `os.prctl_set_thp_disable`, `os.prctl_get_thp_disable`, `os.pthread_getattr_np`.
fn knobs<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let nofile = os.getrlimit(RlimitResource::Nofile).expect("getrlimit");
    let lower = Rlimit {
        soft: nofile.soft.map(|s| s.min(512)),
        hard: nofile.hard,
    };
    let mut out = vec![
        format!("setrlimit {}", shape(&os.setrlimit(RlimitResource::Nofile, lower))),
        format!("round trip {:?}", os.getrlimit(RlimitResource::Nofile).map(|l| l == lower)),
        format!("capget {}", shape(&os.capget())),
    ];
    out.push(format!("merge set {}", shape(&os.prctl_set_memory_merge(false))));
    out.push(format!("merge get {:?}", os.prctl_get_memory_merge()));
    out.push(format!("thp set {}", shape(&os.prctl_set_thp_disable(true))));
    out.push(format!("thp get {:?}", os.prctl_get_thp_disable()));
    out.push(format!("thp unset {}", shape(&os.prctl_set_thp_disable(false))));
    out.push(format!("stack {:?}", os.pthread_getattr_np().map(|s| s.len > 0)));
    out
}

/// What every world answers to [`knobs`].
const KNOBS: &[&str] = &[
    "setrlimit ok",
    "round trip Ok(true)",
    "capget ok",
    "merge set ok",
    "merge get Ok(false)",
    "thp set ok",
    "thp get Ok(true)",
    "thp unset ok",
    "stack Ok(true)",
];

// Isolated: `knobs` sets `PR_SET_THP_DISABLE`, which holds for the whole process; in a process of
// its own the setting goes with it, so no other test runs under it.
#[isolated_test]
#[cfg_attr(miri, ignore = "real process calls")]
fn knobs_on_host() {
    expect(&thread::spawn(|| knobs(&Host)).join().expect("a thread")).eq(KNOBS);
}

#[test]
#[cfg_attr(miri, ignore = "real process calls")]
fn knobs_on_sim() {
    expect(&thread::spawn(|| knobs(&SimWorld::new())).join().expect("a thread")).eq(KNOBS);
}

/// Scheduling: the affinity set back to itself, the default policy, a lower priority, the CPU
/// the thread runs on being one it may run on.
///
/// Doors: `os.sched_getaffinity`, `os.sched_setaffinity`, `os.sched_getcpu`, `os.sched_getscheduler`, `os.sched_setscheduler`, `os.setpriority`.
fn scheduling<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let set = os.sched_getaffinity(None).expect("sched_getaffinity");
    let cpu = os.sched_getcpu().expect("sched_getcpu");
    vec![
        format!("affinity not empty {}", !set.is_empty()),
        format!("set back {}", shape(&os.sched_setaffinity(None, &set))),
        format!("runs inside it {}", set.contains(cpu)),
        format!("policy {:?}", os.sched_getscheduler(None)),
        format!("other {}", shape(&os.sched_setscheduler(None, SchedPolicy::Other, 0))),
        format!("other with a priority {}", shape(&os.sched_setscheduler(None, SchedPolicy::Other, 5))),
        format!("nicer {}", shape(&os.setpriority(None, 5))),
    ]
}

/// What every world answers to [`scheduling`].
const SCHEDULING: &[&str] = &[
    "affinity not empty true",
    "set back ok",
    "runs inside it true",
    "policy Ok(Other)",
    "other ok",
    "other with a priority errno 22",
    "nicer ok",
];

#[test]
#[cfg_attr(miri, ignore = "real scheduling calls")]
fn scheduling_on_host() {
    expect(&thread::spawn(|| scheduling(&Host)).join().expect("a thread")).eq(SCHEDULING);
}

#[test]
#[cfg_attr(miri, ignore = "real scheduling calls")]
fn scheduling_on_sim() {
    expect(&thread::spawn(|| scheduling(&SimWorld::new())).join().expect("a thread")).eq(SCHEDULING);
}

/// Waits whose condition already holds return at once; a wake with no waiter wakes none.
///
/// Doors: `os.futex_wait_by`, `os.futex_wake`, `os.spin_wait_by`, `os.spin_wait64_by`, `os.spin_until_by`, `random.fill`.
fn waits<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let word = AtomicU32::new(1);
    let wide = AtomicU64::new(1);
    let never = Timestamp::MAX;
    os.spin_wait_by(&word, 0, never);
    os.spin_wait64_by(&wide, 0, never);
    os.spin_until_by(&[Watched::from(&word)], never, || Some(()));
    let mut buf = [0u8; 16];
    vec![
        format!("changed {:?}", os.futex_wait_by(&word, 0, never) == Some(WaitEnd::Changed)),
        format!("woke {}", os.futex_wake(&word, 1)),
        format!("random {:?}", w.random().fill(&mut buf)),
    ]
}

/// What every world answers to [`waits`].
const WAITS: &[&str] = &["changed true", "woke 0", "random Ok(())"];

#[test]
#[cfg_attr(miri, ignore = "real futex calls")]
fn waits_on_host() {
    expect(&waits(&Host)).eq(WAITS);
}

#[test]
#[cfg_attr(miri, ignore = "real futex calls")]
fn waits_on_sim() {
    expect(&waits(&SimWorld::new())).eq(WAITS);
}

/// A memfd is a real descriptor: a sanity check that the memfd door the cases use is real.
///
/// Doors: `os.memfd_create`.
fn memfd_is_real<W: RealDescriptors>(w: &W) -> Vec<String> {
    let fd = w.os().memfd_create(c"x", MemfdFlags::CLOEXEC);
    vec![format!("a real descriptor {:?}", fd.map(|f| f.as_fd().try_clone_to_owned().is_ok()))]
}

/// What every world answers to [`memfd_is_real`].
const MEMFD_IS_REAL: &[&str] = &["a real descriptor Ok(true)"];

#[test]
#[cfg_attr(miri, ignore = "`memfd_create` is a foreign call Miri cannot make")]
fn memfd_is_real_on_host() {
    expect(&memfd_is_real(&Host)).eq(MEMFD_IS_REAL);
}

#[test]
#[cfg_attr(miri, ignore = "`memfd_create` is a foreign call Miri cannot make")]
fn memfd_is_real_on_sim() {
    expect(&memfd_is_real(&SimWorld::new())).eq(MEMFD_IS_REAL);
}

/// A helper's body: stores 1 in the word `arg` points to, and returns 7. It touches no thread-local
/// and no lock, so it is sound on a stack of its own while sharing the caller's memory.
extern "C" fn mark(arg: *mut c_void) -> c_int {
    // SAFETY: `arg` is the address of an `AtomicU32` the caller keeps alive until it has waited for
    // this helper.
    let word = unsafe { &*arg.cast::<AtomicU32>() };
    word.store(1, atomic::Ordering::SeqCst);
    7
}

/// A helper's body that ends by a signal: `SIGKILL` to itself (no handler of the caller's can
/// catch it), by raw system calls only.
extern "C" fn fault(_: *mut c_void) -> c_int {
    // SAFETY: `getpid` reads no memory and succeeds, so glibc writes no `errno`.
    let me = unsafe { libc::syscall(libc::SYS_getpid) };
    // SAFETY: as `getpid`: `kill` of this helper reads no memory and succeeds.
    unsafe { libc::syscall(libc::SYS_kill, me, libc::SIGKILL) };
    0
}

/// Two helpers on a stack of their own: one stores to the caller's memory and exits 7, one ends by
/// a signal; each is reaped by the `__WALL` wait, the only wait a helper with no exit signal
/// answers.
///
/// Doors: `os.clone_vm`, `os.waitpid_wall_by`.
fn helpers<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let stack = os.mmap_anon(64 << 10, Prot::READ_WRITE, MapFlags::PRIVATE).expect("mmap_anon");
    let word = AtomicU32::new(0);
    let arg = (&raw const word).cast_mut().cast::<c_void>();
    // SAFETY: `stack` is this case's alone and stays mapped until the wait below returns; `mark`
    // is sound on it (its doc), and `word` outlives the helper.
    let pid = unsafe { os.clone_vm(mark, arg, &stack, Default::default()) }.expect("clone_vm");
    let exited = os.waitpid_wall_by(pid, Timestamp::MAX);
    let stored = word.load(atomic::Ordering::SeqCst);
    // SAFETY: as above; `fault` touches nothing of the caller's.
    let pid = unsafe { os.clone_vm(fault, ptr::null_mut(), &stack, Default::default()) }.expect("clone_vm");
    let signalled = os.waitpid_wall_by(pid, Timestamp::MAX);
    vec![format!("{exited:?} stored {stored}"), format!("{signalled:?}")]
}

/// What every world answers to [`helpers`].
const HELPERS: &[&str] = &["Ok(Some(Exited(7))) stored 1", "Ok(Some(Signalled(Signal(9))))"];

#[test]
#[cfg_attr(miri, ignore = "real clone and wait")]
fn helpers_on_host() {
    expect(&helpers(&Host)).eq(HELPERS);
}

#[test]
#[cfg_attr(miri, ignore = "real clone and wait")]
fn helpers_on_sim() {
    expect(&helpers(&SimWorld::new())).eq(HELPERS);
}

/// The calling thread's own stack: the page holding a local locked, seen resident, unlocked; a
/// range past the stack refused; and the thread's handle, the same twice and another thread's
/// different.
///
/// Doors: `os.mlock_stack`, `os.munlock_stack`, `os.mincore_stack`, `os.pthread_self`, `os.pthread_getattr_np`.
fn own_stack<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let stack = os.pthread_getattr_np().expect("pthread_getattr_np");
    let local = 0_u8;
    let page = (&raw const local).addr() & !(PAGE - 1);
    let here = page - stack.addr..page - stack.addr + PAGE;
    let mut resident = [0_u8; 1];
    let past = stack.len..stack.len + PAGE;
    let me = os.pthread_self();
    let other = thread::scope(|s| s.spawn(|| os.pthread_self()).join().expect("a thread"));
    vec![
        format!("mlock {}", shape(&os.mlock_stack(&stack, here.clone()))),
        format!("mincore {} resident {}", shape(&os.mincore_stack(&stack, here.clone(), &mut resident)), resident[0] & 1),
        format!("munlock {}", shape(&os.munlock_stack(&stack, here))),
        format!(
            "past the stack {} {}",
            shape(&os.mlock_stack(&stack, past.clone())),
            shape(&os.mincore_stack(&stack, past, &mut resident))
        ),
        format!("same handle {} other differs {}", me == os.pthread_self(), me != other),
    ]
}

/// What every world answers to [`own_stack`].
const OWN_STACK: &[&str] = &[
    "mlock ok",
    "mincore ok resident 1",
    "munlock ok",
    "past the stack errno 22 errno 22",
    "same handle true other differs true",
];

#[test]
#[cfg_attr(miri, ignore = "real locking and residency calls")]
fn own_stack_on_host() {
    expect(&thread::spawn(|| own_stack(&Host)).join().expect("a thread")).eq(OWN_STACK);
}

#[test]
#[cfg_attr(miri, ignore = "real locking and residency calls")]
fn own_stack_on_sim() {
    expect(&thread::spawn(|| own_stack(&SimWorld::new())).join().expect("a thread")).eq(OWN_STACK);
}

/// The kernel's sentinel for the pidfs root (`FD_PIDFS_ROOT`, -10002), which a SUT names as its
/// own constant and the world passes to the kernel as given.
// SAFETY: the kernel reads -10002 as the pidfs root wherever a mount descriptor is taken; it is
// never a descriptor number, so nothing closes or reuses it, and it is not -1.
const FD_PIDFS_ROOT: BorrowedFd<'static> = unsafe { BorrowedFd::borrow_raw(-10002) };

/// `FILEID_KERNFS`, the handle type of a pidfs inode.
const FILEID_KERNFS: i32 = 0xfe;

/// A process identity: the process's pidfd, reopened from its pidfs inode through the
/// pidfs root, is the same file.
///
/// Doors: `os.pidfd_open`, `fs.fstat`, `fs.open_by_handle_at`.
fn pidfs_reopen<W: RealDescriptors>(w: &W) -> Vec<String>
where
    for<'a> BorrowedFd<'a>: AsDescriptor<W::Fs>,
{
    let (os, fs) = (w.os(), w.fs());
    let me = os.pidfd_open(os.getpid()).expect("pidfd_open");
    let id = fs.fstat(&me).expect("fstat").id;
    let handle = FileHandle::new(FILEID_KERNFS, id.ino.to_ne_bytes().to_vec());
    let again = fs.open_by_handle_at(&FD_PIDFS_ROOT, &handle, OpenOptions::new().read(true));
    let same = again.and_then(|f| fs.fstat(&f)).map(|m| m.id == id);
    vec![format!("reopened through the pidfs root, the same file {same:?}")]
}

/// What every world answers to [`pidfs_reopen`].
const PIDFS_REOPEN: &[&str] = &["reopened through the pidfs root, the same file Ok(true)"];

#[test]
#[cfg_attr(miri, ignore = "real pidfds")]
fn pidfs_reopen_on_host() {
    expect(&pidfs_reopen(&Host)).eq(PIDFS_REOPEN);
}

#[test]
#[cfg_attr(miri, ignore = "real pidfds")]
fn pidfs_reopen_on_sim() {
    expect(&pidfs_reopen(&SimWorld::new())).eq(PIDFS_REOPEN);
}

/// A socket polled before and after a byte arrives, and a pidfd of a live process, which is not
/// readable: with no wait (the deadline now), and with none (no deadline, a byte ready).
///
/// Doors: `os.poll`, `os.poll_by`, `net.unix_seqpacket_pair`, `net.send_fds`.
fn readiness<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let me = os.pidfd_open(os.getpid()).expect("pidfd_open");
    let (a, b) = w.net().unix_seqpacket_pair().expect("unix_seqpacket_pair");
    let count = |r: io::Result<Option<NonZeroUsize>>| r.map(|n| n.map_or(0, NonZeroUsize::get));
    let before = count(os.poll(&mut [PollEntry::new(&b, Interest::READABLE)]));
    w.net().send_fds(&a, &[], b"x").expect("send");
    let after = count(os.poll_by(&mut [PollEntry::new(&b, Interest::READABLE)], Timestamp::MAX));
    let alive = count(os.poll(&mut [PollEntry::new(&me, Interest::READABLE)]));
    vec![format!("ready before {before:?}, after {after:?}, a live process {alive:?}")]
}

/// What every world answers to [`readiness`].
const READINESS: &[&str] = &["ready before Ok(0), after Ok(1), a live process Ok(0)"];

#[test]
#[cfg_attr(miri, ignore = "real polls")]
fn readiness_on_host() {
    expect(&readiness(&Host)).eq(READINESS);
}

#[test]
#[cfg_attr(miri, ignore = "real polls")]
fn readiness_on_sim() {
    expect(&readiness(&SimWorld::new())).eq(READINESS);
}

/// A system under test's long-lived object: a quote feed that keeps its world's fork guard from
/// construction, as `ForkGuard`'s contract asks, and refuses its per-process state in a child.
struct QuoteFeed<W: World> {
    guard: ForkGuardOf<W>,
    last: f64,
}

impl<W: World> QuoteFeed<W> {
    /// Opens the feed in `w`'s process.
    fn open(w: &W) -> Self {
        Self {
            guard: w.os().fork_guard(),
            last: 6050.25,
        }
    }
    /// Returns the last SPX quote, in the process that opened the feed only.
    fn last_price(&self) -> Result<f64, Forked> {
        self.guard.check()?;
        Ok(self.last)
    }
}

/// A fork the case runs its child body in: the body's value is the child's exit code, which the
/// fork answers (`None` when the child did not exit).
type Fork<'a> = &'a mut dyn FnMut(&mut dyn FnMut() -> i32) -> Option<i64>;

/// Forks the process with `fork(2)` itself, as a program on `Host` does: runs `body` in the
/// child, ends the child with its value (101 when it panics), and answers the child's exit code.
fn plain_fork(body: &mut dyn FnMut() -> i32) -> Option<i64> {
    // SAFETY: an isolated test's process has no thread but this one and the harness's main
    // thread, which waits holding no lock, so the child's copy of every lock is free.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork: {}", io::Error::last_os_error());
    if pid == 0 {
        let code = catch_unwind(AssertUnwindSafe(body)).unwrap_or(101);
        // SAFETY: `_exit` ends the child at once, running none of the parent's exit handlers or
        // destructors on the child's copies.
        unsafe { libc::_exit(code) };
    }
    let mut status = 0;
    // SAFETY: waits for the child just forked, writing its status into a local.
    let reaped = unsafe { libc::waitpid(pid, &raw mut status, 0) };
    assert_eq!(reaped, pid, "waitpid: {}", io::Error::last_os_error());
    libc::WIFEXITED(status).then(|| i64::from(libc::WEXITSTATUS(status)))
}

/// A guard the system under test made in the parent reads forked in a forked child, where its
/// check refuses and its assert panics with `Forked`; in the parent it reads unforked before the
/// fork and after.
///
/// Doors: `os.fork_guard`.
/// Resources: `fork_guard.is_forked`, `fork_guard.check`, `fork_guard.assert`.
fn sut_guard<W: World>(w: &W, fork: Fork<'_>) -> Vec<String> {
    let feed = QuoteFeed::open(w);
    let before = format!("parent {:?} forked {}", feed.last_price(), feed.guard.is_forked());
    let child = fork(&mut || {
        let refused = feed.last_price() == Err(Forked);
        let asserted = catch_unwind(AssertUnwindSafe(|| feed.guard.assert())).is_err_and(|p| p.is::<Forked>());
        i32::from(feed.guard.is_forked()) | i32::from(refused) << 1 | i32::from(asserted) << 2
    });
    vec![
        before,
        format!("child forked, refused, asserted {child:?}"),
        format!("parent after {:?} forked {}", feed.last_price(), feed.guard.is_forked()),
    ]
}

/// What every world answers to [`sut_guard`].
const SUT_GUARD: &[&str] = &["parent Ok(6050.25) forked false", "child forked, refused, asserted Some(7)", "parent after Ok(6050.25) forked false"];

#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn sut_guard_on_host() {
    expect(&sut_guard(&Host, &mut plain_fork)).eq(SUT_GUARD);
}

#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn sut_guard_on_sim() {
    let w = SimWorld::new();
    expect(&sut_guard(&w, &mut |body| w.fork_with(|_cw| body()).value().as_i64())).eq(SUT_GUARD);
}

/// How many [`Book`]s were dropped in this process.
static BOOKS_DROPPED: AtomicU32 = AtomicU32::new(0);

/// An order book whose drop is counted: the resource a `ChildSafe` keeps for its process.
struct Book(Vec<f64>);

impl Drop for Book {
    fn drop(&mut self) {
        BOOKS_DROPPED.fetch_add(1, atomic::Ordering::Relaxed);
    }
}

/// `ChildSafe` over the world's guard: its deref reads the value in the parent; in a forked child
/// it panics with `Forked`, `get` refuses, and the child's drop forgets the value, while the
/// parent's drop of its own copy drops it.
///
/// Doors: `os.fork_guard`.
/// Resources: `fork_guard.is_forked`, `fork_guard.assert`.
fn child_safe<W: World>(w: &W, fork: Fork<'_>) -> Vec<String> {
    let mut book = Some(ChildSafe::new(w.os().fork_guard(), Book(vec![6050.25])));
    let parent = book.as_ref().map(|b| format!("parent reads {} forked {}", b.0[0], b.is_forked()));
    let child = fork(&mut || {
        let book = book.take().expect("the child's copy");
        let deref = catch_unwind(AssertUnwindSafe(|| book.0[0])).is_err_and(|p| p.is::<Forked>());
        let get = book.get().is_err();
        drop(book);
        i32::from(deref) | i32::from(get) << 1 | i32::from(BOOKS_DROPPED.load(atomic::Ordering::Relaxed) == 0) << 2
    });
    drop(book);
    vec![
        parent.unwrap_or_default(),
        format!("child deref panicked, get refused, drop forgot {child:?}"),
        format!("the parent's copy dropped {}", BOOKS_DROPPED.load(atomic::Ordering::Relaxed)),
    ]
}

/// What every world answers to [`child_safe`].
const CHILD_SAFE: &[&str] = &[
    "parent reads 6050.25 forked false",
    "child deref panicked, get refused, drop forgot Some(7)",
    "the parent's copy dropped 1",
];

#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn child_safe_on_host() {
    expect(&child_safe(&Host, &mut plain_fork)).eq(CHILD_SAFE);
}

#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn child_safe_on_sim() {
    let w = SimWorld::new();
    expect(&child_safe(&w, &mut |body| w.fork_with(|_cw| body()).value().as_i64())).eq(CHILD_SAFE);
}

/// A wait for a count ends at its deadline on the world's clock, and takes a count a thread adds
/// meanwhile; a descriptor that is no event counter takes none.
///
/// Doors: `os.eventfd`, `os.eventfd_read_by`, `os.eventfd_write`, `os.eventfd_write_by`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_wait_for_an_event_count_is_on_the_worlds_clock() {
    let w = SimWorld::new();
    let os = w.os();
    let events = os.eventfd(0, EventfdFlags::empty()).expect("an event counter");
    expect(&os.eventfd_read_by(&events, w.clock().now()).expect("a look")).eq(None);
    thread::scope(|s| {
        s.spawn(|| os.eventfd_write(&events, 3).expect("added"));
        expect(&os.eventfd_read_by(&events, Timestamp::MAX).expect("waited").map(NonZeroU64::get)).eq(Some(3));
    });
    expect(&os.eventfd_write_by(&events, 2, Timestamp::MAX).expect("room")).eq(Some(()));
    let file = os.memfd_create(c"no-counter", MemfdFlags::CLOEXEC).expect("a file");
    expect(&os.eventfd_write_by(&file, 1, Timestamp::MAX).map_err(|e| e.kind())).eq(Err(ErrorKind::InvalidInput));
}
