//! `SimWorld`: a test's world, built from a scenario's `world:` key, by `sim.world()` in a
//! `#[sim_test]`, or by `SimWorld::new()` in code.

use core::{
    any::Any,
    cell::{Cell, RefCell},
    fmt,
    panic::Location,
    sync::atomic::{AtomicBool, AtomicUsize, Ordering},
};
use std::{
    boxed::Box,
    string::{String, ToString},
    sync::{Arc, Mutex, PoisonError},
    thread, thread_local,
    vec::Vec,
};

use worldports::{Cells, KernelTooOld, KernelVersion};
use worldports_host::{LibcRandom, running_kernel};

use super::{
    ANSWERED_LATER, DeclinedCall, Journal, ReportedLeak, SimEnv, SimFs, SimKernel, SimLoader, SimNet, SimOs, SimProcesses, SimShm, SimSignals, SimThreads, TestId, WorldError,
    decl::{WorldDecl, later_env},
    machine::PoolCounters,
    os::children::{ChildSide, Record},
    provider,
    runner::RunnerWorld,
};
use crate::SimClock;
use cleantest_report::Report;

pub(crate) mod build;
mod contract;
mod end;
pub(crate) mod home;
mod join;
pub(crate) mod keys;
mod machine;
mod parked;
mod process;
pub(crate) mod real;

pub(crate) use self::{
    home::{Home, started_affinity},
    machine::{Machine, UnixListener, machine_seed},
    process::Process,
};

/// The threads this process runs (`Threads:` in `/proc/self/status`); `None` when unreadable.
pub(crate) fn running_threads() -> Option<u32> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    status.lines().find_map(|l| l.strip_prefix("Threads:")).and_then(|n| n.trim().parse().ok())
}

/// A test's world: every door to the outside a SUT may open, simulated.
///
/// A world is one process's view of one simulated machine. A thread `w.threads()` starts is at
/// home in its world, with every thread it starts: a call it makes on another world's handle is
/// declined, naming both. The test's own thread has no home, and may reach every world it holds.
///
/// Fresh per test, named by its [`TestId`], driven by one clock, recorded in one [`Journal`]. Every
/// part is present; a part nobody declares is the empty host.
///
/// A world ends when its test ends, not when its last clone drops: at the scenario's end, at
/// the end of the `#[sim_test]`, or when the value [`SimWorld::new`] returned drops (the end of
/// the test fn). Its end checks run then, and on a pass everything it made is removed; on a
/// failure the evidence moves to `target/cleantest/<slug>-<n>/`. A clone is a reference-count
/// increment; a clone a SUT's thread keeps past the end sees a closed world, whose every
/// outside call is refused and written to the evidence.
///
/// Three ways in: a scenario's `s.world()` (the world its `world:` key declares), a
/// `#[sim_test]`'s `sim.world()` (on the `Sim`'s clock), and [`SimWorld::new`] in code.
///
/// A child [`SimWorld::fork_with`] forks runs on the world its closure is given: every door of
/// the parent's world (each `World` method, the methods below, and every call of a part or
/// journal taken from it) panics there, naming the door, before it takes any lock another
/// thread may have held at the fork.
pub struct SimWorld {
    inner: Arc<Inner>,
    /// The handle whose drop ends the world: the one `SimWorld::new` returned, or the one the
    /// scenario or the `Sim` keeps. Clones are not owners.
    owner: bool,
}

impl Clone for SimWorld {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
            owner: false,
        }
    }
}

pub(crate) struct Inner {
    pub(crate) process: Arc<Process>,
    pub(crate) fs: SimFs,
    pub(crate) env: SimEnv,
    pub(crate) os: SimOs,
    net: SimNet,
    signals: SimSignals,
    processes: SimProcesses,
    shm: SimShm,
    loader: SimLoader,
    random: LibcRandom<SimKernel>,
    pub(crate) threads: SimThreads,
    test_id: TestId,
    /// The end checks ran.
    ended: AtomicBool,
    /// The directory was kept or removed: the world is closed.
    finalised: AtomicBool,
    /// A scenario owns the world: its declined calls are taken with `expect_declined`, which
    /// checks them, never with `take_declined`.
    scenario: AtomicBool,
    /// Failures holding the world: it is closed when the last drops, not at the owner's drop.
    pending: AtomicUsize,
    /// Where `World::cached`, `cached_by` and `install` keep this world's values: the contract's
    /// own store, so a look while another thread makes a value, a wait for one and a forked
    /// child's view of them are the contract's. The lock is held only to copy the handle, never
    /// while a value is made; [`SimWorld::forget_cached`] replaces the store.
    cells: Mutex<Cells>,
}

thread_local! {
    static BUILDING: RefCell<Option<SimWorld>> = const { RefCell::new(None) };
    static REFUSED: RefCell<Option<Box<dyn Report>>> = const { RefCell::new(None) };
    /// A `#[sim_test]` runs on this thread: its world is `sim.world()`.
    static IN_SIM: Cell<bool> = const { Cell::new(false) };
}

impl Default for SimWorld {
    /// [`SimWorld::new`].
    #[track_caller]
    fn default() -> Self {
        Self::new()
    }
}

impl SimWorld {
    /// Returns a world with nothing declared: its clock at `t+0s`, moved only by
    /// the test (`w.clock().advance(d)`), no files, no environment. For a test that needs time and
    /// nothing else; a world with files or variables is declared in a scenario's `world:` key.
    /// The world is named by the test (nextest runs one test per process and names it) or else
    /// by this call's site, never by the thread that calls; it ends when this value drops.
    ///
    /// # Panics
    /// Inside a `#[sim_test]`, whose world is `sim.world()` (on the sim's clock: one timeline);
    /// when the world's directory cannot be made.
    #[must_use]
    #[track_caller]
    pub fn new() -> Self {
        let at = Location::caller();
        assert!(
            !IN_SIM.with(Cell::get),
            "SimWorld::new() inside a #[sim_test]: the test's world is `sim.world()`, on the sim's clock; a second world would have a second timeline"
        );
        match <Self as RunnerWorld>::build(WorldDecl::default(), SimClock::at_zero(), TestId::made_at(at)) {
            Ok(w) => w,
            Err(e) => panic!("SimWorld::new: {e}"),
        }
    }
    /// The process this world is the view of, for its parts' handles.
    pub(crate) fn process(&self) -> &Arc<Process> {
        &self.inner.process
    }
    /// The world's kernel.
    pub(crate) fn kernel(&self) -> &SimKernel {
        self.inner.os.kernel()
    }
    /// The world's files.
    pub(crate) fn fs_sim(&self) -> &SimFs {
        &self.inner.fs
    }
    /// Every value `w.cached` holds, forgotten: each `init` runs again at its next call (a
    /// value already handed out stays valid).
    pub(crate) fn forget_cached(&self) {
        // Each value is kept for the process when made, so one handed out outlives its store.
        *self.inner.cells.lock().unwrap_or_else(PoisonError::into_inner) = Cells::new();
    }
    /// The store this world's cells are kept in.
    pub(crate) fn cells(&self) -> Cells {
        *self.inner.cells.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Gives this world, a forked child's prepared before the fork, its parent's store: a real
    /// fork's child keeps its parent's statics, so it reads the values the parent's `cached`
    /// made (the same addresses) and runs no `init` for them. A cell a parent's thread was
    /// still making at the fork reads as empty in the child, which makes its own.
    pub(crate) fn share_cells(&self, parent: &Self) {
        let cells = parent.cells();
        *self.inner.cells.lock().unwrap_or_else(PoisonError::into_inner) = cells;
    }
    /// Returns the mappings the process holds, as the world recorded them (`/proc/self/maps`'
    /// view):
    /// what a library's test helper reads to check which of them are its own.
    ///
    /// # Panics
    ///
    /// In a child `fork_with` forked, on the parent's world.
    #[must_use]
    #[track_caller]
    pub fn mappings(&self) -> Vec<super::LiveMapping> {
        self.guard("w.mappings()");
        self.inner.process.maps.list()
    }
    /// Returns a huge page pool's counters as the model shows them now, the touched pages of
    /// every live mapping charged first; `None` for a size the machine has no pool of.
    ///
    /// # Panics
    ///
    /// In a child `fork_with` forked, on the parent's world.
    #[must_use]
    #[track_caller]
    pub fn pool(&self, page_size: usize) -> Option<PoolCounters> {
        self.guard("w.pool()");
        if let Some(c) = self.child_side().and_then(|side| side.pool(page_size)) {
            return Some(c);
        }
        self.inner.process.maps.refresh(&self.inner.process.machine.host);
        let c = self.inner.process.machine.host.lock().pool(page_size).map(PoolCounters::from);
        if let (Some(b), Some(c)) = (self.inner.process.machine.blocks.get(), c) {
            b.publish_pool(page_size, c);
        }
        c
    }
    /// Returns the record of every effect: `expect(&w.journal()).is(..)`.
    ///
    /// # Panics
    ///
    /// In a child `fork_with` forked, on the parent's world.
    #[must_use]
    #[track_caller]
    pub fn journal(&self) -> Journal {
        self.guard("w.journal()");
        self.inner.process.journal.clone()
    }
    /// Returns the identity of the test that owns this world.
    #[must_use]
    pub fn test_id(&self) -> &TestId {
        &self.inner.test_id
    }
    /// Takes the calls this world refused that no test has taken: a test that expects a
    /// declined call checks it here (`expect(&w.take_declined()).len(1)`), and the world's end no
    /// longer fails the test with it. For a world built in code; a scenario's world is taken
    /// with `expect_declined:` in YAML or `s.expect_declined()` in code, which check what they
    /// take.
    ///
    /// # Panics
    ///
    /// In a child `fork_with` forked, on the parent's world. On a scenario's world, naming
    /// `s.expect_declined()`: a declined call taken here would be
    /// checked by nothing. When a declined call is one the host model would answer (a library lookup,
    /// an `ioctl` or `io_uring` opcode, a `/proc`, `/sys` or `/dev` read): a test that expected
    /// it would break once the world answers it.
    #[must_use]
    #[track_caller]
    pub fn take_declined(&self) -> Vec<DeclinedCall> {
        self.guard("w.take_declined()");
        assert!(
            !self.inner.scenario.load(Ordering::Acquire),
            "take_declined() on a scenario's world: take its declined calls with `s.expect_declined()` (in code) or `expect_declined:` (in YAML), which check them; a call taken here would be checked by nothing"
        );
        if let Some(r) = self.inner.process.journal.answered_later().first() {
            panic!("take_declined(): {r}; it {ANSWERED_LATER}");
        }
        self.inner.process.journal.take_declined()
    }

    /// Takes the leaks the program has reported (`os.report_leak`) so far, in the order it
    /// reported them: a test that makes a release fail checks them here, and the world's end no
    /// longer fails the test with them.
    ///
    /// # Panics
    ///
    /// In a child `fork_with` forked, on the parent's world.
    #[must_use]
    #[track_caller]
    pub fn take_leaks(&self) -> Vec<ReportedLeak> {
        self.guard("w.take_leaks()");
        self.inner.process.journal.take_leaks()
    }
}

impl SimWorld {
    /// Whether this world's `Shm` mapped the region at `addr`, still mapped.
    pub(crate) fn holds_region(&self, addr: usize) -> bool {
        self.inner.os.kernel().holds_region(addr)
    }
    /// The world over `process`, its parts made from it; a forked child's loader is taken from
    /// its parent's, `parent`.
    fn assemble(process: Arc<Process>, env: SimEnv, fs: SimFs, id: TestId, parent: Option<&SimLoader>) -> Self {
        let loader = match parent {
            Some(p) => SimLoader::forked_from(p, &process),
            None => SimLoader::new(&process),
        };
        let kernel = SimKernel::new(Arc::clone(&process), fs.clone());
        let os = SimOs::new(Arc::clone(&process), kernel.clone());
        let processes = SimProcesses::new(&os, &env);
        Self {
            inner: Arc::new_cyclic(|world| Inner {
                fs,
                env,
                net: SimNet::new(os.clone()),
                signals: SimSignals::new(&os),
                processes,
                threads: SimThreads::new(&os, world),
                os,
                random: LibcRandom::with_kernel(kernel.clone()),
                shm: SimShm::new(Arc::clone(&process), kernel),
                loader,
                process,
                test_id: id,
                ended: AtomicBool::new(false),
                finalised: AtomicBool::new(false),
                scenario: AtomicBool::new(false),
                pending: AtomicUsize::new(0),
                cells: Mutex::new(Cells::new()),
            }),
            owner: true,
        }
    }
    /// Makes this world the one its process's fakes answer for, when it simulates a library:
    /// called by a child, in the child, whose one thread is at home in no world: the only other
    /// world it can name is its parent's, which refuses it.
    pub(crate) fn bind_process(&self) {
        Home::none().settle();
        if self.inner.process.libraries.any_simulated() {
            provider::only_world(&self.inner);
        }
    }
    /// Records `n` as the threads this child ran when it joined its world, the baseline a
    /// refused futex wait compares against ([`Process::threads_at_join`]).
    pub(crate) fn record_threads_at_join(&self, n: u32) {
        self.inner.process.threads_at_join.store(n, Ordering::Relaxed);
    }
    /// The world as its simulated libraries hold it.
    pub(crate) fn inner_ref(&self) -> &Arc<Inner> {
        &self.inner
    }
    /// Refuses this world in a process it does not belong to (the parent's world in a forked
    /// child), naming `door`.
    #[track_caller]
    #[inline]
    fn guard(&self, door: &'static str) {
        self.inner.process.journal.guard().check(door);
    }
    /// The world's declared environment variables, for a child's real environment.
    pub(crate) fn env_vars(&self) -> Vec<(String, String)> {
        self.inner.env.declared()
    }
    /// The child's side, when this world is a child's.
    pub(crate) fn child_side(&self) -> Option<&ChildSide> {
        self.inner.process.participant.child_side()
    }
    pub(crate) fn child_side_shared(&self) -> Option<Arc<ChildSide>> {
        self.inner.process.participant.child_side_shared()
    }
    /// Sends the verb's value to the test process (a child's world only).
    pub(crate) fn child_send_outcome(&self, bytes: &[u8]) {
        if let Some(side) = self.child_side() {
            side.send_bytes(Record::Outcome, bytes);
        }
    }
    /// Sends one record to the test process (a child's world only).
    pub(crate) fn child_send(&self, kind: Record, text: &str) {
        if let Some(side) = self.child_side() {
            side.send(kind, text);
        }
    }
}

impl RunnerWorld for SimWorld {
    fn set_in_sim(on: bool) {
        IN_SIM.with(|c| c.set(on));
    }
    fn build(decl: WorldDecl, clock: SimClock, id: TestId) -> Result<Self, WorldError> {
        if let Some(e) = later_env() {
            return Err(e);
        }
        Self::alone(decl, clock, id)
    }
    fn take_takeable(&self) -> Vec<DeclinedCall> {
        self.inner.process.journal.take_takeable()
    }
    fn answered_later(&self) -> Vec<String> {
        self.inner.process.journal.answered_later()
    }
    fn declined_count(&self) -> usize {
        self.inner.process.journal.declined_count()
    }
    fn mark_scenario(&self) {
        self.inner.scenario.store(true, Ordering::Release);
    }
    fn is_same(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
    fn sim_clock(&self) -> &SimClock {
        &self.inner.process.machine.clock
    }
    fn ordinal(&self) -> u32 {
        self.inner.process.machine.dirs.ordinal()
    }
    fn kept_shown(&self) -> String {
        self.inner.process.machine.dirs.kept_shown()
    }
    fn has_dir(&self) -> bool {
        self.inner.process.machine.dirs.made().is_some()
    }
    fn excerpt(&self, n: usize) -> (Vec<String>, usize) {
        let lines = self.inner.process.journal.lines();
        let total = lines.len();
        let skip = total.saturating_sub(n);
        (lines.into_iter().skip(skip).collect(), total)
    }
    fn end_checks(&self) -> Vec<String> {
        self.inner.checks()
    }
    fn hold(&self) {
        self.inner.pending.fetch_add(1, Ordering::AcqRel);
    }
    fn release(&self) {
        if self.inner.pending.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.inner.finalise(thread::panicking());
        }
    }
    fn finalise(&self, keep: bool) {
        self.inner.finalise(keep);
    }
    fn building<R>(&self, f: impl FnOnce() -> R) -> (R, Option<Box<dyn Report>>) {
        struct Guard<'a>(&'a SimWorld);
        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                BUILDING.with(|b| *b.borrow_mut() = None);
                if thread::panicking() {
                    self.0.inner.process.machine.failed.store(true, Ordering::Release);
                }
            }
        }
        BUILDING.with(|b| *b.borrow_mut() = Some(self.clone()));
        let g = Guard(self);
        let r = f();
        drop(g);
        (r, REFUSED.with(|r| r.borrow_mut().take()))
    }
    fn building_now() -> Option<Self> {
        BUILDING.with(|b| b.borrow().clone())
    }
    fn refuse_start(why: Box<dyn Report>) {
        REFUSED.with(|r| *r.borrow_mut() = Some(why));
    }
    fn handles(&self) -> usize {
        Arc::strong_count(&self.inner)
    }
    fn settle_parked() {
        parked::settle();
    }
    fn park_end(&self, end: Box<dyn FnOnce()>) {
        parked::park(&self.inner, self.inner.test_id.to_string(), end);
    }
}

impl fmt::Debug for SimWorld {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimWorld").field("test_id", &self.inner.test_id.to_string()).finish_non_exhaustive()
    }
}

impl Drop for SimWorld {
    fn drop(&mut self) {
        if self.owner {
            self.inner.end();
            return;
        }
        // Two handles left, this one and an owner: when a parked scenario's end holds that
        // owner, this was the last handle the test held, and the scenario ends now, on its
        // thread. The parked owner is on this thread alone, so the count cannot rise meanwhile.
        if Arc::strong_count(&self.inner) == 2
            && let Some(end) = parked::take(&self.inner)
        {
            end();
        }
    }
}

/// Every resource a test kept with `leak()`, for the rest of the process: held here, so it stays
/// reachable from a `static` (the region mapped, the descriptor open), never dropped.
static KEPT_RESOURCES: Mutex<Vec<Box<dyn Any + Send>>> = Mutex::new(Vec::new());

/// A test world's kernel check: the running kernel first, since the world passes the calls whose
/// effect is the caller's own to it (a `process_madvise`, a guard region), then the kernel the
/// world declares (`world.host.kernel`), which the SUT reads.
pub(crate) fn both_kernels(running: &Result<(), KernelTooOld>, declared: &str) -> Result<(), KernelTooOld> {
    running.clone()?;
    KernelVersion::check_release(declared).map(drop)
}

/// Panics, naming `world`, when the running kernel is older than Linux 7.0: the first use of a
/// part that reaches the kernel refuses it, so no call runs on an older one. One load of the
/// process's cached check after the first.
#[inline]
#[track_caller]
fn kernel_checked(world: &str) {
    if let Err(e) = running_kernel() {
        panic!("{world}: {e}");
    }
}

/// Holds `KEPT_RESOURCES` across a fork: a leaf, taken by `leak()` with nothing inside it.
pub(crate) fn hold_kept_resources() -> impl Sized {
    KEPT_RESOURCES.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Holds a kept resource for the rest of the process (`Leak::leak` in a test world).
pub(crate) fn keep_for_process(resource: impl Any + Send) {
    KEPT_RESOURCES.lock().unwrap_or_else(PoisonError::into_inner).push(Box::new(resource));
}
