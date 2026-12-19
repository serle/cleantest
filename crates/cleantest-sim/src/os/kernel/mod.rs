//! `SimKernel`: the kernel under a test world's pass-through parts, the host's typed parts over
//! it. Each typed call of a part the world records announces itself (`enter`): the world's end refuses it, and a fault
//! declared on its entry or site fires there, before any effect. The calls whose answer is the
//! machine's are answered from the host model and never made; the calls whose effect is
//! the caller's own (its memory, descriptors and threads) are made, with the huge-page stand-in,
//! the PID map and the world's paths put in on the way; and the call is journaled as it leaves,
//! once, naming what `SimOs` announced it touches.
//!
//! A resource's release reaches the kernel with no call open (`LibcMapping`'s drop unmaps,
//! `LibcFd`'s closes): it is journaled as a drop, and the model's record follows it. A call of a
//! part the world only passes on (the threads, the host's clock) opens a call the world keeps no
//! record of: no fault fires on it and it journals no line.

mod addresses;
mod counters;
mod datagrams;
mod descriptors;
mod frame;
mod memory;
mod model;
mod network;
mod objects;
mod processes;
mod release;
mod shm;
mod signals;
mod sockets;

use core::{
    any::Any,
    cmp::Ordering,
    ffi::{CStr, c_int, c_void},
    fmt,
    num::NonZeroUsize,
    ops::Range,
    panic::Location,
    ptr::NonNull,
};
use std::{
    borrow::ToOwned,
    collections::BTreeMap,
    format,
    io::{self, IoSliceMut},
    net::SocketAddr,
    os::fd::{AsFd, BorrowedFd, OwnedFd, RawFd},
    path::{Path, PathBuf},
    string::{String, ToString},
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    vec::Vec,
};

use worldports::{
    CapSet, CloneVm, CpuSet, DevlinkHandle, DevlinkInfo, DevlinkPort, DevmemFragment, DevmemTokens, EswitchMode, EthtoolDrvInfo, EthtoolFeature, EthtoolRings, EventfdFlags, ExitStatus,
    GetrandomFlags, IoasMapFlags, IommuOption, IovaRanges, MapFlags, MbindFlags, MemPolicy, MemPolicyFlags, MemfdFlags, Metadata, MlockAllFlags, MoveFlags, MsyncFlags, NetAddr, NetdevQueue, NodeMask,
    PageScan, PageScanReport, PageSize, Pgid, Pid, Prot, Pthread, QueueBindings, QueueType, Reach, RecvMsg, Rlimit, RlimitResource, RwFlags, SchedPolicy, SendMsg, Shutdown, Signal, SockOpt,
    SocketDomain, SocketKind, StatFs, Statx, StatxMask, ThreadMemPolicy, ThreadStack, Tid, TxReport, Uname, Vma, WallClockId, WallTime, XdpBind, XdpCaps,
};
use worldports_host::{EpollCtl, Fcntl, Kernel, Leaked, Linux, Prctl, RawCall, SiteObserver, TypedCall, XdpRing};

pub(crate) use self::addresses::Addresses;
use self::{counters::counter_rows, datagrams::message_rows, frame::Note, network::network_rows, objects::objects_rows, processes::process_rows, signals::signal_rows, sockets::socket_rows};
pub(crate) use self::{
    frame::{Call, announce, announce_create, begin_call},
    model::signal_name,
    objects::{DmaBuf, Fence, Objects, nvme_generic_rdev},
    shm::region_tie,
};
use super::{declined_panic, memory::HugeObject};
use crate::{
    Process, SimFs,
    alloc_depth::{WorldCall, world_depth},
    fs::AFTER_END,
    machine::Hold,
    sched::run,
    shm::errno_name,
    site,
};
use cleantest_process::kernel as raw;

/// The parts whose calls the world records: each is journaled, counted at its point, and may
/// have a fault declared on it. A call of any other part (the threads, the host's told clock) is
/// passed on with no record.
const RECORDED: [&str; 6] = ["os", "shm", "net", "signals", "processes", "random"];

/// The real calls the world passes to the kernel beside the ones it makes itself (the methods
/// below): what the threads part is made of, whose effect is the caller's own threads, and the reads by which a descriptor a library hands in
/// (`os.adopt_fd`) is told a socket or a file (its `SO_TYPE`, the `fdinfo` this kernel's own
/// `openat` opens), which change nothing. Every other real call is refused: it would be made
/// unmodelled and unjournaled.
pub(crate) const ADMITTED: [RawCall; 6] = [RawCall::Clone3, RawCall::FutexWait, RawCall::SchedYield, RawCall::PidfdOpenThread, RawCall::Ppoll, RawCall::Read];

/// The real calls `Host`'s typed calls may make that a part of the world answers first, so they
/// are never made, and are refused if they ever are: the search of the real `PATH` for a program
/// (`processes.spawn`), which is the world's own, among the commands it declares.
pub(crate) const NEVER_REACHED: [RawCall; 1] = [RawCall::StdFile];

/// The kernel a test world's pass-through parts are built over: faults, the journal and the host
/// model put under `Host`'s own typed parts.
///
/// Cloned into every resource its parts make, which release through it.
#[derive(Clone)]
pub struct SimKernel {
    state: Arc<KernelState>,
}

/// A world's kernel, held without keeping the world alive: a ring's, which may outlive it.
#[derive(Clone)]
pub(crate) struct WeakKernel(Weak<KernelState>);

impl WeakKernel {
    /// The kernel, while its world lives.
    pub(crate) fn upgrade(&self) -> Option<SimKernel> {
        self.0.upgrade().map(|state| SimKernel { state })
    }
}

/// What every clone of one world's kernel shares.
struct KernelState {
    process: Arc<Process>,
    /// The world's files: socket paths and `msync`'s durability go through them.
    fs: SimFs,
    /// The descriptors the parts made, by number: each one's entry in the process's holds.
    fds: Mutex<BTreeMap<RawFd, Held>>,
    /// The regions kept on purpose, mapped for the process's life: where, how long, and their names.
    kept_regions: Mutex<Vec<(usize, usize, String)>>,
}

/// A descriptor the world's parts made and the process holds.
struct Held {
    _hold: Hold,
}

/// A mapped shared-memory region.
pub(crate) struct Region {
    name: String,
    pub(crate) len: usize,
    /// Its number in the journal's region book.
    id: u64,
    /// A huge-page region's object in the host model's pools, released when it unmaps.
    _huge: Option<Arc<HugeObject>>,
}

impl fmt::Debug for SimKernel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimKernel").finish_non_exhaustive()
    }
}

impl SimKernel {
    pub(crate) fn new(process: Arc<Process>, fs: SimFs) -> Self {
        let objects = &process.machine.objects;
        let nodes = if process.leads { fs.generic_nodes() } else { Vec::new() };
        for (controller, namespace, at) in nodes {
            // The node is the world's own file; the table names it an NVMe namespace's
            // generic character device. One that cannot be opened stays a plain file.
            if let Ok(f) = std::fs::OpenOptions::new().read(true).write(true).open(&at) {
                let _ = objects.add(&OwnedFd::from(f), objects::Object::NvmeGeneric { controller, namespace });
            }
        }
        Self {
            state: Arc::new(KernelState {
                process,
                fs,
                fds: Mutex::new(BTreeMap::new()),
                kept_regions: Mutex::default(),
            }),
        }
    }
    pub(crate) fn process(&self) -> &Arc<Process> {
        &self.state.process
    }
    /// The world's files.
    pub(crate) fn fs(&self) -> &SimFs {
        &self.state.fs
    }
    /// A handle that does not keep the world alive.
    pub(crate) fn downgrade(&self) -> WeakKernel {
        WeakKernel(Arc::downgrade(&self.state))
    }
    fn fds(&self) -> MutexGuard<'_, BTreeMap<RawFd, Held>> {
        self.state.fds.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn regions(&self) -> MutexGuard<'_, BTreeMap<usize, Region>> {
        self.state.process.regions.lock().unwrap_or_else(PoisonError::into_inner)
    }
    fn kept_regions(&self) -> MutexGuard<'_, Vec<(usize, usize, String)>> {
        self.state.kept_regions.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Whether this world's record holds a region mapped at `addr`.
    pub(crate) fn holds_region(&self, addr: usize) -> bool {
        self.regions().contains_key(&addr)
    }
    /// Declines the open call with `why`, failing the test, and closes it: the call journals no
    /// line of its own. Answers `EPERM` when the thread is already panicking.
    #[track_caller]
    pub(crate) fn decline<T>(&self, call: String, why: String) -> io::Result<T> {
        let world = frame::close();
        let msg = self.process().journal.decline("os", call, why, Location::caller());
        drop(world);
        declined_panic(msg);
        Err(io::Error::from_raw_os_error(libc::EPERM))
    }
}

/// The entry's part (`os`) and call (`munmap`).
fn split(entry: &'static str) -> (&'static str, &'static str) {
    entry.split_once('.').unwrap_or(("os", entry))
}

/// The journal line's detail for a call of `Os`: what `SimOs` announced it touches (else the
/// typed call's own text), then the answer the world shows.
fn os_detail(shown: String, answer: Option<String>) -> String {
    match answer {
        None => shown,
        Some(a) if shown.is_empty() => a,
        Some(a) => format!("{shown} = {a}"),
    }
}

/// The journal line's detail for a call of `Shm`: the region's name, and for a region made, its
/// length and page size (`orders 4096B Base`).
fn shm_detail(name: String, create: Option<(usize, PageSize)>) -> String {
    match create {
        Some((len, pages)) => format!("{name} {len}B {pages:?}"),
        None => name,
    }
}

impl SiteObserver for SimKernel {
    #[track_caller]
    fn enter_site(&self, site: &'static str, call: &'static str) {
        site::enter(&self.process().journal, site, call);
    }
    fn leave_site(&self) {
        site::leave();
    }
    #[track_caller]
    fn reach_point(&self, point: &'static str, payload: Option<&mut dyn Any>) {
        self.process().reach(point, payload);
    }
}

// SAFETY: every call is answered as *Mapped*, *In range*, *No effect on `Err`*, *Own
// descriptors*, *True facts* and *As Linux* ask: each memory, descriptor and process call that
// is made is `Linux`'s own call with the arguments given (or, for the huge-page stand-in, a
// mapping of the run asked for, made by `Linux`'s calls in a reservation of its own); each
// refusal is an `Err` made before any effect; each modelled call (locking, policy, scheduling,
// identities) is one the typed parts trust no answer of; and `fstatfs` answers a stand-in file as
// the hugetlbfs file it stands for, whose mappings this kernel makes in its page size. The
// methods below cite the promise each keeps.
unsafe impl Kernel for SimKernel {
    const REACH: Reach = Reach::REAL;
    fn admits_real(&self, call: RawCall) -> bool {
        debug_assert!(!NEVER_REACHED.contains(&call), "a part of the world answers before {call:?} is asked for");
        ADMITTED.contains(&call)
    }
    #[track_caller]
    fn enter(&self, call: &TypedCall<'_>) -> io::Result<()> {
        let entry = call.entry();
        // A release is told with no entry of a part (`LibcFd::drop`), and an async call may end
        // on another thread: neither opens a call here, so the raw calls of a release see none.
        if !entry.contains('.') || !call.nests() {
            return Ok(());
        }
        if world_depth() == 0 {
            self.answer_posted()?;
        }
        let world = WorldCall::enter();
        let (part, name) = split(entry);
        if !RECORDED.contains(&part) {
            frame::open(entry, world, Note::default(), true);
            return Ok(());
        }
        let region = (part == "shm").then(|| call.to_string());
        let create = if entry == "shm.create" { frame::take_create() } else { None };
        let shown = if part == "shm" { None } else { frame::take_shown(entry) };
        if !call.refusable() {
            // A call that cannot fail: its answer is journaled, and it is never refused or
            // faulted, nor counted at a point.
            frame::open(entry, world, Note { shown, ..Note::default() }, false);
            return Ok(());
        }
        let process = self.process();
        if process.journal.is_closed() {
            let what = region.as_ref().map_or_else(|| name.to_owned(), |r| format!("region {r}"));
            let msg = process.journal.decline(part, what, AFTER_END.to_owned(), Location::caller());
            declined_panic(msg);
            return Err(io::Error::from_raw_os_error(libc::EPERM));
        }
        let path = region.as_ref().map(|r| PathBuf::from(format!("/dev/shm/{r}")));
        let since = process.machine.since_run_began();
        process.arrive(entry, site::current(), path.as_deref());
        if let Some(f) = process.machine.faults.fire(&process.name, entry, site::current(), path.as_deref(), since, None) {
            let detail = match region {
                Some(r) => shm_detail(r, create),
                None => shown.unwrap_or_else(|| call.to_string()),
            };
            process.journal.record_text(part, name, format!("{detail} {}", f.errno_name));
            return Err(io::Error::from_raw_os_error(f.errno));
        }
        frame::open(
            entry,
            world,
            Note {
                shown,
                region,
                create,
                ..Note::default()
            },
            false,
        );
        Ok(())
    }
    fn leave(&self, call: &TypedCall<'_>, outcome: Result<(), &io::Error>) {
        let Some(mut frame) = frame::close_of(call.entry()) else { return };
        if frame.silent {
            return;
        }
        let (part, name) = split(frame.entry);
        let detail = match frame.note.region.take() {
            Some(region) => shm_detail(region, frame.note.create),
            None => os_detail(frame.note.shown.take().unwrap_or_else(|| call.to_string()), frame.note.answer.take()),
        };
        let line = match outcome {
            Ok(()) => detail,
            Err(e) => format!("{detail} {}", errno_name(e)).trim_start().to_owned(),
        };
        let journal = &self.process().journal;
        journal.record_text(part, name, line);
        for (call, line) in frame.note.after.drain(..) {
            journal.record_text(part, call, line);
        }
    }
    fn leave_unwound(&self, call: &TypedCall<'_>) {
        // The body unwound: the call leaves with no line, as a call whose guard closed it.
        drop(frame::close_of(call.entry()));
    }
    #[track_caller]
    fn leak(&self, resource: Leaked<'_>) {
        let _world = WorldCall::enter();
        self.keep(resource);
    }
    fn hand_over(&self, fd: BorrowedFd<'_>) -> io::Result<()> {
        let _world = WorldCall::enter();
        self.drop_hold(fd);
        Ok(())
    }

    #[track_caller]
    unsafe fn mmap(&self, addr: Option<NonNull<u8>>, len: NonZeroUsize, prot: Prot, flags: MapFlags, fd: Option<BorrowedFd<'_>>, offset: u64) -> io::Result<NonNull<u8>> {
        // An `AF_XDP` socket maps the ring at the offset.
        if let Some(ring) = fd.and_then(|fd| self.xsk_backing(fd, offset)) {
            let ring = ring?;
            // SAFETY: the caller's contract (`Kernel::mmap`'s `# Safety`), passed on: the same
            // run, now of the ring's own file, shared with the world's end of the ring only.
            return unsafe { self.map(addr, len, prot, flags, Some(ring.as_fd()), 0) };
        }
        // A modelled dma-buf maps the memfd range under it.
        if let Some(under) = fd.and_then(|fd| self.dma_buf_backing(fd, offset, len.get())) {
            let (memfd, at) = under?;
            // SAFETY: the caller's contract (`Kernel::mmap`'s `# Safety`), passed on: the same
            // run, now of the memfd the dma-buf's pages are.
            return unsafe { self.map(addr, len, prot, flags, Some(memfd.as_fd()), at) };
        }
        // SAFETY: the caller's contract (`Kernel::mmap`'s `# Safety`), passed on.
        unsafe { self.map(addr, len, prot, flags, fd, offset) }
    }
    #[track_caller]
    unsafe fn munmap(&self, addr: NonNull<u8>, len: NonZeroUsize) -> io::Result<()> {
        // SAFETY: the caller's contract (`Kernel::munmap`'s `# Safety`), passed on.
        unsafe { self.unmap(addr, len) }
    }
    #[track_caller]
    unsafe fn mprotect(&self, addr: NonNull<u8>, len: usize, prot: Prot) -> io::Result<()> {
        // SAFETY: the caller's contract (`Kernel::mprotect`'s `# Safety`), passed on.
        unsafe { self.protect(addr, len, prot) }
    }
    #[track_caller]
    unsafe fn madvise(&self, addr: NonNull<u8>, len: usize, advice: c_int) -> io::Result<()> {
        // SAFETY: the caller's contract (`Kernel::madvise`'s `# Safety`), passed on.
        unsafe { self.advise(addr, len, advice) }
    }
    #[track_caller]
    unsafe fn process_madvise(&self, pidfd: BorrowedFd<'_>, ranges: &[(usize, usize)], advice: c_int) -> io::Result<usize> {
        // SAFETY: the caller's contract (`Kernel::process_madvise`'s `# Safety`), which is the
        // adapter's; the call is made as asked (*In range*).
        unsafe { raw::process_madvise(pidfd, ranges, advice) }
    }
    #[track_caller]
    fn msync(&self, addr: NonNull<u8>, len: usize, flags: MsyncFlags) -> io::Result<()> {
        self.sync(addr, len, flags)
    }
    #[track_caller]
    fn mseal(&self, addr: NonNull<u8>, len: usize) -> io::Result<()> {
        self.on_run(addr, len)?;
        raw::mseal(addr.as_ptr(), len)
    }
    #[track_caller]
    fn mincore(&self, addr: NonNull<u8>, len: usize, out: &mut [u8]) -> io::Result<()> {
        self.on_run(addr, len)?;
        raw::mincore(addr.as_ptr(), len, out)
    }
    #[track_caller]
    fn mlock(&self, addr: NonNull<u8>, len: usize) -> io::Result<()> {
        self.lock_range(addr, len)
    }
    #[track_caller]
    fn mlock2(&self, addr: NonNull<u8>, len: usize, _on_fault: bool) -> io::Result<()> {
        self.lock_range(addr, len)
    }
    #[track_caller]
    fn munlock(&self, addr: NonNull<u8>, len: usize) -> io::Result<()> {
        self.unlock_range(addr, len)
    }
    #[track_caller]
    fn mlockall(&self, flags: MlockAllFlags) -> io::Result<()> {
        self.lock_all(flags)
    }
    #[track_caller]
    fn munlockall(&self) -> io::Result<()> {
        self.process().state().unlock_bytes(u64::MAX);
        Ok(())
    }
    #[track_caller]
    fn mbind(&self, addr: NonNull<u8>, len: usize, policy: MemPolicy, nodes: &NodeMask, _flags: MbindFlags) -> io::Result<()> {
        self.on_run(addr, len)?;
        if !matches!(policy, MemPolicy::Default | MemPolicy::Local) {
            self.host().nodes(nodes)?;
        }
        Ok(())
    }
    #[track_caller]
    fn set_mempolicy(&self, policy: MemPolicy, flags: MemPolicyFlags, nodes: &NodeMask) -> io::Result<()> {
        self.model().set_mempolicy(policy, flags, nodes)
    }
    #[track_caller]
    fn get_mempolicy(&self) -> io::Result<ThreadMemPolicy> {
        Ok(self.process().state().get_mempolicy())
    }
    #[track_caller]
    fn move_pages(&self, pid: Option<Pid>, pages: &[usize], nodes: Option<&[i32]>, status: &mut [i32], _flags: MoveFlags) -> io::Result<()> {
        self.move_modelled(pid, pages, nodes, status)
    }
    #[track_caller]
    fn pagemap_scan(&self, base: usize, range: Range<usize>, scan: &PageScan) -> io::Result<PageScanReport> {
        self.scan(base, range, scan)
    }
    #[track_caller]
    fn procmap_query(&self, address: usize) -> io::Result<Option<Vma>> {
        self.area_at(address)
    }
    fn default_huge_page(&self) -> Option<usize> {
        Some(self.host().default_huge())
    }

    #[track_caller]
    fn memfd_create(&self, name: &CStr, flags: MemfdFlags) -> io::Result<OwnedFd> {
        self.memfd(name, flags)
    }
    #[track_caller]
    fn memfd_secret(&self) -> io::Result<OwnedFd> {
        if !self.host().has_secretmem() {
            return Err(io::Error::from_raw_os_error(libc::ENOSYS));
        }
        raw::memfd_secret().map(|fd| self.hold(fd, "descriptor"))
    }
    #[track_caller]
    fn ftruncate(&self, fd: BorrowedFd<'_>, len: u64) -> io::Result<()> {
        self.size(fd, len)
    }
    #[track_caller]
    fn fcntl(&self, fd: BorrowedFd<'_>, command: Fcntl) -> io::Result<i32> {
        raw::fcntl(fd, command)
    }
    #[track_caller]
    fn dup(&self, fd: BorrowedFd<'_>) -> io::Result<OwnedFd> {
        raw::dup(fd).map(|fd| self.hold(fd, "descriptor"))
    }
    #[track_caller]
    fn dup_cloexec(&self, fd: BorrowedFd<'_>) -> io::Result<OwnedFd> {
        raw::dup_cloexec(fd).map(|fd| self.hold(fd, "descriptor"))
    }
    #[track_caller]
    fn kcmp_file(&self, a: BorrowedFd<'_>, b: BorrowedFd<'_>) -> io::Result<Ordering> {
        raw::kcmp_file(a, b)
    }
    #[track_caller]
    fn close(&self, fd: OwnedFd) -> io::Result<()> {
        self.close_held(fd)
    }

    #[track_caller]
    fn getpid(&self) -> Pid {
        let p = self.process().state().getpid();
        self.answer("os.getpid", format!("{}", p.as_raw()));
        p
    }
    #[track_caller]
    fn getppid(&self) -> Pid {
        let p = self.process().state().getppid();
        self.answer("os.getppid", format!("{}", p.as_raw()));
        p
    }
    #[track_caller]
    fn gettid(&self) -> Tid {
        let t = self.process().state().gettid();
        self.answer("os.gettid", format!("{}", t.as_raw()));
        Tid::from_raw(t.as_raw()).expect("invariant: a model TID is positive")
    }
    #[track_caller]
    fn clock_gettime(&self, _clock: WallClockId) -> WallTime {
        // Every wall clock reads the world's: the calendar time its clock was started at, moved
        // by the test's advances.
        run::tells_time("os.clock_gettime");
        self.process().machine.clock.wall_now_unobserved()
    }
    #[track_caller]
    fn pidfd_open(&self, pid: Pid) -> io::Result<OwnedFd> {
        if let Some(resident) = self.resident(pid.as_raw()) {
            return self.pidfd_of(&resident);
        }
        if let Some(fd) = self.process().started.pidfd(pid.as_raw()) {
            return fd.map(|fd| self.hold(fd, "descriptor"));
        }
        let real = self.process().real_pid(pid)?;
        raw::pidfd_open(real).map(|fd| self.hold(fd, "descriptor"))
    }
    #[track_caller]
    fn prctl(&self, option: Prctl) -> io::Result<i32> {
        self.process_control(option)
    }
    #[track_caller]
    fn pthread_self(&self) -> Pthread {
        let me = raw::pthread_self();
        self.answer("os.pthread_self", format!("{:#x}", me.raw()));
        me
    }
    #[track_caller]
    fn pthread_getattr_np(&self) -> io::Result<ThreadStack> {
        raw::thread_stack()
    }
    #[track_caller]
    unsafe fn clone_vm(&self, body: extern "C" fn(*mut c_void) -> c_int, top: NonNull<u8>, arg: *mut c_void, flags: CloneVm) -> io::Result<Pid> {
        // SAFETY: the caller's contract (`Kernel::clone_vm`'s `# Safety`), passed on to the real
        // call (*As Linux*).
        unsafe { raw::clone_vm(body, top.as_ptr(), arg, flags) }
    }
    #[track_caller]
    fn wait4(&self, pid: Pid) -> io::Result<Option<ExitStatus>> {
        self.wait_helper(pid)
    }

    #[track_caller]
    fn uname(&self) -> io::Result<Uname> {
        Ok(self.host().uname())
    }
    #[track_caller]
    fn getrlimit(&self, resource: RlimitResource) -> io::Result<Rlimit> {
        self.process().state().getrlimit(resource)
    }
    #[track_caller]
    fn setrlimit(&self, resource: RlimitResource, limit: Rlimit) -> io::Result<()> {
        self.model().setrlimit(resource, limit)
    }
    #[track_caller]
    fn geteuid(&self) -> u32 {
        let u = self.host().uid();
        self.answer("os.geteuid", format!("{u}"));
        u
    }
    #[track_caller]
    fn getuid(&self) -> u32 {
        let u = self.host().uid();
        self.answer("os.getuid", format!("{u}"));
        u
    }
    #[track_caller]
    fn capget(&self) -> io::Result<CapSet> {
        Ok(self.host().caps())
    }
    #[track_caller]
    fn sched_setaffinity(&self, pid: Option<Pid>, set: &CpuSet) -> io::Result<()> {
        self.model().setaffinity(pid, set)
    }
    #[track_caller]
    fn sched_getaffinity(&self, pid: Option<Pid>) -> io::Result<CpuSet> {
        self.model().getaffinity(pid)
    }
    #[track_caller]
    fn sched_setscheduler(&self, pid: Option<Pid>, policy: SchedPolicy, priority: i32) -> io::Result<()> {
        self.own(pid)?;
        self.model().setscheduler(policy, priority)
    }
    #[track_caller]
    fn sched_getscheduler(&self, pid: Option<Pid>) -> io::Result<SchedPolicy> {
        self.own(pid)?;
        Ok(self.process().state().getscheduler())
    }
    #[track_caller]
    fn sched_getcpu(&self) -> io::Result<u32> {
        Ok(self.model().getcpu())
    }
    #[track_caller]
    fn setpriority(&self, pid: Pid, nice: i32) -> io::Result<()> {
        self.own_thread(pid)?;
        self.model().setpriority(nice)
    }
    #[track_caller]
    fn getrandom(&self, buf: &mut [u8], _flags: GetrandomFlags) -> io::Result<usize> {
        self.process().random(buf);
        Ok(buf.len())
    }
    #[track_caller]
    fn ethtool_drvinfo(&self, ifname: &str) -> io::Result<EthtoolDrvInfo> {
        self.host().drvinfo(ifname)
    }

    #[track_caller]
    unsafe fn iommufd_option(&self, _iommufd: BorrowedFd<'_>, _option: IommuOption, _object_id: u32, _set: Option<u64>) -> io::Result<u64> {
        self.unmodelled_device("iommufd_option", "IOMMU_OPTION on /dev/iommu")
    }
    #[track_caller]
    unsafe fn iommufd_iova_ranges(&self, _iommufd: BorrowedFd<'_>, _ioas_id: u32) -> io::Result<IovaRanges> {
        self.unmodelled_device("iommufd_iova_ranges", "IOMMU_IOAS_IOVA_RANGES on /dev/iommu")
    }
    #[track_caller]
    unsafe fn iommufd_map(&self, _iommufd: BorrowedFd<'_>, _ioas_id: u32, _user_va: usize, _length: u64, _iova: u64, _flags: IoasMapFlags) -> io::Result<u64> {
        self.unmodelled_device("iommufd_map", "IOMMU_IOAS_MAP on /dev/iommu")
    }
    #[track_caller]
    unsafe fn iommufd_unmap(&self, _iommufd: BorrowedFd<'_>, _ioas_id: u32, _iova: u64, _length: u64) -> io::Result<u64> {
        self.unmodelled_device("iommufd_unmap", "IOMMU_IOAS_UNMAP on /dev/iommu")
    }
    #[track_caller]
    unsafe fn dfl_port_dma_map(&self, _port: BorrowedFd<'_>, _user_addr: usize, _length: u64) -> io::Result<u64> {
        self.unmodelled_device("dfl_port_dma_map", "DFL_FPGA_PORT_DMA_MAP on /dev/dfl-port.N")
    }
    #[track_caller]
    unsafe fn dfl_port_dma_unmap(&self, _port: BorrowedFd<'_>, _iova: u64) -> io::Result<()> {
        self.unmodelled_device("dfl_port_dma_unmap", "DFL_FPGA_PORT_DMA_UNMAP on /dev/dfl-port.N")
    }

    #[track_caller]
    fn send_fds(&self, socket: BorrowedFd<'_>, fds: &[BorrowedFd<'_>], bytes: &[u8]) -> io::Result<usize> {
        self.send(socket, fds, bytes)
    }
    #[track_caller]
    fn recv_fds(&self, socket: BorrowedFd<'_>, buf: &mut [u8], max_fds: usize) -> io::Result<(usize, Vec<OwnedFd>)> {
        self.receive("net.recv_fds", socket, buf, max_fds)
    }
    #[track_caller]
    fn recv_fds_into(&self, socket: BorrowedFd<'_>, buf: &mut [u8], max_fds: usize, take: impl FnMut(OwnedFd)) -> io::Result<usize> {
        let (n, fds) = self.receive("net.unix_stream_recv_fds", socket, buf, max_fds)?;
        fds.into_iter().for_each(take);
        Ok(n)
    }

    #[track_caller]
    fn shm_open(&self, name: &CStr, create: bool) -> io::Result<OwnedFd> {
        self.region_open(name, create).map(|fd| self.hold(fd, "descriptor"))
    }
    #[track_caller]
    fn shm_unlink(&self, name: &CStr) -> io::Result<()> {
        self.region_unlink(name)
    }
    #[track_caller]
    fn fstat(&self, fd: BorrowedFd<'_>) -> io::Result<Metadata> {
        raw::fstat(fd)
    }
    #[track_caller]
    fn fstatfs(&self, fd: BorrowedFd<'_>) -> io::Result<StatFs> {
        self.filesystem_of(fd).map(|real| self.statfs_modelled(fd, real))
    }

    objects_rows!();
    network_rows!();
    socket_rows!();
    message_rows!();
    #[track_caller]
    fn epoll_create1(&self) -> io::Result<OwnedFd> {
        self.poller_made()
    }
    #[track_caller]
    fn epoll_ctl(&self, epfd: BorrowedFd<'_>, op: EpollCtl, fd: BorrowedFd<'_>, events: u32, data: u64) -> io::Result<()> {
        self.poller_changed(epfd, op, fd, events, data)
    }
    counter_rows!();
    signal_rows!();
    process_rows!();
}
