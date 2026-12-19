//! `w.fork_with(f)`: the one fork in a test world. The parent reserves the child's slot, makes
//! its ring and, before `fork()`, builds the child's whole world: a fresh machine model and
//! process, so their locks are new and no other thread can hold them. It holds the process-global
//! locks the child can reach (std's output locks, `cached`'s kept values, `leak()`'s kept
//! resources, the world directories' ordinals and the process directory's lock, and the fakes'
//! process binding) across glibc's `fork()`. The child moves the fork generation on (so the
//! parent's world is refused there), releases its copies, binds its own world's fakes, and waits
//! until the parent has its pidfd before it runs `f`, sends `f`'s value and `_exit`s.
//!
//! ```text
//!  parent: reserve slot k (arm word 0) and the child's model PID ─ make its ring ─ a pipe
//!          build the child's side and world (fresh: its own L and journal; its cells the
//!          parent's store, whose made values the child's copy keeps; its loader the parent's
//!          issuer, with a copy of its open record)
//!          install the panic hook (once, before the first fork)
//!          take stdout ─ stderr ─ KEPT_RESOURCES ─ ORDINALS ─ PROCESS_DIR ─ LIVE ─ HANDED
//!  fork()  ─► parent: release; pidfd_open(child); bind the PID; write the go
//!             child:  generation + 1; release; bind its fakes; side live; read (waits for the
//!                     go); run f;
//!                     outcome; _exit
//! ```
//!
//! The parent world's own locks (`L`, the journal's buffer) are not held: the child never takes
//! them, since each of its doors and its journal refuse the parent's world
//! ([`WorldGeneration`]) before any lock. The cells' store has no lock: a cell a sibling thread
//! was making at the fork reads as empty in the child, by the contract's fork generation.
//!
//! A model checker tried the fork against threads holding each of these locks: every lock the
//! child can reach is free in it, it never acts on the parent's world, and it always ends.

mod baseline;
mod copy;
mod ending;
mod guard;

#[cfg(test)]
use core::cell::Cell;
use core::{panic::AssertUnwindSafe, ptr, sync::atomic::Ordering};
use std::{
    format, fs,
    io::{self, PipeReader, PipeWriter, Read as _, Write as _},
    panic,
    path::Path,
    string::ToString,
    sync::atomic::AtomicU32,
};

#[cfg(test)]
pub(crate) use self::baseline::ANY_THREADS;
pub use self::guard::SimForkGuard;
pub(crate) use self::guard::WorldGeneration;
use super::children::{Blocks, Child, ChildSide, Descriptor, Record, RingFile, exit_now, model_pid, no_slot, wire_encode};
use crate::{dirs, provider, world::hold_kept_resources};
use cleantest_process::{panic_text, ring::Consumer};
use worldports::Signal;
use worldports_host::running_kernel;

use crate::SimWorld;
use cleantest_process::kernel as raw;

/// The forks this process made, for each fork's ring name.
static FORKS: AtomicU32 = AtomicU32::new(0);

/// A forked child's exit status when `f` panicked.
const EXIT_PANICKED: i32 = 101;

/// A forked child's exit status when its parent never gave it the go (the fork failed after it).
const EXIT_ABANDONED: i32 = 102;

impl SimWorld {
    /// Forks the test process: the child runs `f` on its own joined world and ends; the parent
    /// gets the child's handle. The child's outcome is `f`'s value (`exited: 3`), or its panic.
    ///
    /// ```ignore
    /// let child = w.fork_with(|_w| 3);
    /// expect(&child.wait()).is("exited: 3");
    /// ```
    ///
    /// **Who may fork.** The test process may have no thread but the caller and the harness's
    /// main thread, which waits holding nothing (libtest's, running one test at a time; nextest's
    /// process per test): a forked child keeps whatever lock another thread held at the fork, for
    /// ever. Any other thread (a sibling test under parallel `cargo test`, one the test or the SUT
    /// started) refuses the fork. Write the test as `#[isolated_test]`, whose body runs in a process
    /// of its own however the harness runs, and start no thread before the fork.
    ///
    /// **`f` may then do what a single-threaded program may:** allocate, print, take locks and
    /// start threads, since no lock it reaches was held by another thread at the fork. It runs on
    /// its own joined world; the parent's world is refused there.
    ///
    /// # Panics
    ///
    /// When another thread runs beside the caller and the main thread (naming each); when the
    /// fork cannot be prepared or `fork()` fails (after giving back the slot and ring it prepared);
    /// inside a child: only the test process forks a world. And, naming the limit, before
    /// anything is made, when the child's world would not see what this one holds: a machine past
    /// the huge-page pools, a park or kill naming the child, or an rlimit or affinity set through
    /// the world; or when ended children whose handles are still held take the slots.
    #[track_caller]
    pub fn fork_with(&self, f: impl FnOnce(Self) -> i32) -> Child {
        self.process().journal.guard().check("fork_with");
        assert!(self.child_side().is_none(), "fork_with in a child: only the test process forks its world");
        if let Err(e) = baseline::check() {
            panic!("{e}");
        }
        self.fork_inner(f).unwrap_or_else(|e| {
            // A refusal that names its door already says `fork_with`.
            let e = e.to_string();
            if e.starts_with("fork_with: ") { panic!("{e}") } else { panic!("fork_with: {e}") }
        })
    }
    fn fork_inner(&self, f: impl FnOnce(Self) -> i32) -> io::Result<Child> {
        // The name the fork will take; a fork refused before its slot is reserved takes none, so
        // the next one is named as if it had not been tried (forks are made from one thread).
        let name = format!("test.fork-{}", FORKS.load(Ordering::Relaxed));
        self.refuse_unseen("fork_with", Some(&name))?;
        if let Some(m) = self.process().machine.memories.live() {
            return Err(io::Error::other(format!(
                "fork_with: device memory `{m}` is not retired; a forked child would reach a copy of it its world does not know"
            )));
        }
        let blocks = self.blocks()?;
        let (slot, word) = blocks.clock.reserve().ok_or_else(|| no_slot(blocks, "fork_with"))?;
        FORKS.fetch_add(1, Ordering::Relaxed);
        let ring_path = blocks.dir.join("rings").join(format!("{name}.out"));
        // The child's clock starts at the time it reads here, which no later advance reaches.
        blocks.publish_time(|| self.process().machine.clock.now_unobserved().as_nanos());
        if let Some(w) = blocks.waits.slot(slot) {
            // The reservation's winner resets the arm word before the child exists.
            w.arm.store(0, Ordering::Release);
        }
        let ring = RingFile::create(&ring_path)?;
        let model = match self.process().machine.pid_reserve(&name) {
            Ok(m) => m,
            Err(e) => {
                give_back(blocks, slot, word.generation(), ring, &ring_path);
                return Err(e);
            }
        };
        // What a fork that did not happen, or whose child was killed before it ran, gives back.
        let abandon = |ring| {
            self.process().machine.pid_exit(model);
            give_back(blocks, slot, word.generation(), ring, &ring_path);
        };
        let desc = Descriptor {
            name: name.clone(),
            test: self.test_id().to_string(),
            slot,
            generation: word.generation(),
            pid: model,
            libraries: self.process().libraries.lines().to_vec(),
            faults: self.process().machine.faults.foreign(),
            wall: self.process().machine.clock.wall_anchor().as_unix_nanos(),
            ..Descriptor::default()
        };
        let prepared = io::pipe().and_then(|go| {
            let side = ChildSide::prepare(&blocks.dir, &desc, &ring_path)?;
            let w = SimWorld::join_forked(&blocks.dir, &desc, side, self).map_err(io::Error::other)?;
            Ok((go, w))
        });
        let ((go_reader, mut go_writer), prepared) = match prepared {
            Ok(p) => p,
            Err(e) => {
                abandon(ring);
                return Err(e);
            }
        };
        // Every door checks the running kernel once per process: settled here, so the child
        // never waits on a check another thread had begun at the fork.
        let _ = running_kernel();
        ending::install_hook();
        let (pid, failed) = {
            let held = hold_process_locks();
            // SAFETY: glibc's `fork()`, so the child's TID and robust list are its own; the child
            // runs only `child` below and `_exit`s, never returning into the caller.
            let pid = unsafe { libc::fork() };
            // Read before any drop below can overwrite `errno`.
            let failed = (pid < 0).then(io::Error::last_os_error);
            if pid == 0 {
                drop(go_writer);
                child(held, go_reader, prepared, f);
            }
            drop(held);
            (pid, failed)
        };
        // The parent's copy of the child's world: never live here, so dropping it sends and ends
        // nothing.
        drop(prepared);
        drop(go_reader);
        if let Some(e) = failed {
            abandon(ring);
            return Err(e);
        }
        // The child is blocked reading the pipe, so it is alive and its PID is still its own.
        // A child that cannot be given its go is killed before it runs `f`, and reaped.
        let kill_unstarted = || {
            let _ = raw::kill(pid, Signal::KILL);
            // SAFETY: `waitpid` on our own unreaped child, with no status pointer.
            while unsafe { libc::waitpid(pid, ptr::null_mut(), 0) } < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {}
        };
        let pidfd = match raw::pidfd_open(pid) {
            Ok(fd) => fd,
            Err(e) => {
                kill_unstarted();
                abandon(ring);
                return Err(e);
            }
        };
        // Bound before the go, so every participant finds the child from its first step.
        self.process().machine.pid_bind(model, pid);
        #[cfg(test)]
        LAST_PID.with(|p| p.set(pid));
        if let Err(e) = send_go(&mut go_writer) {
            drop(pidfd);
            kill_unstarted();
            abandon(ring);
            return Err(e);
        }
        drop(go_writer);
        self.journal().record_text("process", "forked", format!("{name} pid {model}"));
        Ok(Child::adopt(self.clone(), name, model_pid(model), pidfd, slot, word, ring))
    }
}

/// Takes the process-global locks a forked child's worlds can reach and another thread may hold:
/// std's output locks first, then `leak()`'s kept resources, the world
/// directories' ordinals and the process directory's lock (with the once-per-process directory
/// caches settled before them) and the fakes' lists: the live worlds (the child binds through
/// it) and, inside it, the handed blocks. The real loader takes no lock, so a simulated world
/// passing a library to it needs none held. Nothing else is taken while one of the world locks
/// is held. The output locks come first because a thread may take a world lock while it holds one
/// (a `Display` that calls `w.cached` while it is printed): it then waits for the fork instead of
/// deadlocking it.
fn hold_process_locks() -> impl Sized {
    let output = hold_output();
    (output, hold_kept_resources(), dirs::hold_for_fork(), provider::hold_for_fork())
}

/// std's stdout and stderr locks: a child's `println!`/`eprintln!` (uncaptured) takes them, and
/// a sibling printing at the fork would leave them held for ever there. stdout is taken (and
/// flushed, so the child's copy holds none of the parent's pending bytes) before stderr; a thread
/// that takes stdout's lock while it holds stderr's can deadlock against the fork, the hazard
/// `fork_with` documents.
fn hold_output() -> impl Sized {
    let mut out = io::stdout().lock();
    let _ = out.flush();
    (out, io::stderr().lock())
}

/// Gives the forked child its go. A crate test makes it fail, as the write to a child that died
/// before reading it does.
fn send_go(go: &mut PipeWriter) -> io::Result<()> {
    #[cfg(test)]
    if FAIL_GO.with(Cell::get) {
        return Err(io::Error::from_raw_os_error(libc::EPIPE));
    }
    go.write_all(&[1])
}

#[cfg(test)]
std::thread_local! {
    /// Set, this thread's next fork fails to give its child the go.
    pub(crate) static FAIL_GO: Cell<bool> = const { Cell::new(false) };
    /// The real PID of this thread's last forked child, read by the crate test that fails its go.
    pub(crate) static LAST_PID: Cell<i32> = const { Cell::new(0) };
}

/// Gives back what a fork that did not happen prepared: the slot goes `Gone` then `Free`, and
/// the ring file is removed.
fn give_back(blocks: &Blocks, slot: usize, generation: u16, ring: RingFile<Consumer>, path: &Path) {
    if let Some(s) = blocks.clock.slot(slot) {
        s.gone(generation);
        s.free(s.word());
    }
    drop(ring);
    let _ = fs::remove_file(path);
}

/// The forked child: moves the fork generation on, releases its copies of the held locks, marks
/// its prepared side live, waits for the parent's go, runs `f`, sends its value and ends. Nothing
/// before `f` allocates or maps.
fn child(held: impl Sized, mut go: PipeReader, w: SimWorld, f: impl FnOnce(SimWorld) -> i32) -> ! {
    WorldGeneration::forked();
    // The copies were taken by this thread before the fork, so this thread releases them.
    drop(held);
    w.bind_process();
    // A forked child runs the forking thread alone; counted, not read, since nothing here allocates.
    w.record_threads_at_join(1);
    if let Some(side) = w.child_side_shared() {
        side.go_live();
        ending::enter(side);
    }
    // Until the parent holds this child's pidfd, the child must not exit: a test process that
    // ignores `SIGCHLD` would have its PID reaped and maybe reused before `pidfd_open`.
    if go.read_exact(&mut [0]).is_err() {
        exit_now(EXIT_ABANDONED);
    }
    drop(go);
    ending::enter_f();
    let outcome = panic::catch_unwind(AssertUnwindSafe(|| f(w.clone())));
    ending::leave_f();
    match outcome {
        Ok(v) => {
            w.child_send_outcome(&wire_encode(&v));
            drop(w);
            exit_now(v & 0xFF);
        }
        Err(p) => {
            w.child_send(Record::Panicked, &panic_text(&*p));
            exit_now(EXIT_PANICKED);
        }
    }
}
