//! `SimOs`: a test world's system calls. Every call but the waits and the fork guard is
//! `Host`'s own typed call (`LibcOs`) over [`SimKernel`], where faults fire, the journal is
//! written and the host model answers the calls whose answer is the machine's. The waits are the
//! world clock's protocol, a model and no pass-through, so they are this wrapper's own; so is the
//! fork guard, which reads the world's fork generation.

pub(crate) mod children;
mod counters;
pub(crate) mod fork;
pub(crate) mod host;
mod kernel;
pub(crate) mod memory;
mod pids;
mod poller;
pub(crate) mod process;
pub(crate) mod ring;
mod sharing;
mod wait_table;

use core::{
    cmp::Ordering,
    ffi::{CStr, c_int, c_void},
    fmt,
    num::{NonZeroU32, NonZeroU64, NonZeroUsize},
    ops::Range,
    panic::Location,
    sync::atomic::{self, AtomicU32, AtomicU64},
};
use std::{
    borrow::ToOwned,
    format, io,
    os::fd::{AsRawFd, OwnedFd},
    string::{String, ToString as _},
    sync::Arc,
    thread,
    vec::Vec,
};

use self::host::{bytes, protection};
pub(crate) use self::kernel::WeakKernel;
#[cfg(test)]
pub(crate) use self::kernel::{ADMITTED, NEVER_REACHED};
pub(crate) use self::kernel::{Addresses, Call, DmaBuf as DmaBufObject, Fence as FenceObject, Objects, Region, announce, announce_create, begin_call, region_tie};
pub(crate) use self::memory::fd_name;
pub(crate) use self::poller::Pollers;
use self::wait_table::Mask;
pub(crate) use self::wait_table::poll_events;
pub use self::{
    fork::SimForkGuard,
    kernel::SimKernel,
    memory::{LiveMapping, MappingBacking},
    ring::{SimCompletion, SimRing},
};
use super::{Process, alloc_depth::WorldCall, reported_leak::ReportedLeak, shm::errno_name, site};
use crate::{SimClock, sched::run};
use std::{
    os::fd::{AsFd as _, IntoRawFd, RawFd},
    path::Path,
};

use worldports::{
    Advice, AsDescriptor, CapSet, CloneVm, CpuFeatures, CpuSet, DiscardAdvice, EventfdFlags, ExitStatus, HandBackError, IoasMapFlags, IommuOption, IovaRanges, MapFlags, Mapping, MbindFlags,
    MemPolicy, MemPolicyFlags, MemfdFlags, MlockAllFlags, MoveFlags, MsyncFlags, NodeMask, Os, PageScan, PageScanReport, Pgid, Pid, PollEntry, ProcessAdvice, Prot, Pthread, RingIssuer, Rlimit,
    RlimitResource, SchedPolicy, Seals, Signal, StatusFlag, StatusFlags, ThreadMemPolicy, ThreadStack, Tid, Timestamp, Uname, Unmapped, Vma, WaitEnd, WallClockId, WallTime, Watched,
};
use worldports::{DescriptorKind, DmaBuf, DmaBufInfo, Event, Interest, OpaqueFd, Pins, ProcessIdentity, SyncAccess, SyncFile, SyncFileInfo, Syncobj, Token, UdmabufLimits};
use worldports_host::{HostDescriptor, LibcFd, LibcMapping, LibcOs, LibcPidfd, LibcPoller};

/// The typed calls under a test world's `Os`: `Host`'s, over the world's kernel. Its clock is the
/// world's, and reads no deadline here: every call that takes one is this wrapper's own.
pub(crate) type Inner = LibcOs<SimClock, SimKernel>;

/// A resource named in a call, as the inner typed calls read it: the same descriptor.
struct InnerDescriptor<'a>(HostDescriptor<'a>);
impl AsDescriptor<Inner> for InnerDescriptor<'_> {
    #[inline]
    fn as_descriptor(&self) -> HostDescriptor<'_> {
        self.0
    }
}
/// `r` named for the inner typed calls.
fn inner_descriptor<R: AsDescriptor<SimOs> + ?Sized>(r: &R) -> InnerDescriptor<'_> {
    InnerDescriptor(r.as_descriptor())
}

/// A test's system calls: real where the effect is the caller's own, modelled where the answer is
/// the machine's, every call journaled and every call a point a fault may fire on.
#[derive(Clone)]
pub struct SimOs {
    inner: Inner,
    pub(crate) process: Arc<Process>,
}
impl fmt::Debug for SimOs {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimOs").finish_non_exhaustive()
    }
}

impl SimOs {
    pub(crate) fn new(process: Arc<Process>, kernel: SimKernel) -> Self {
        Self {
            inner: LibcOs::with_kernel(process.machine.clock.clone(), kernel),
            process,
        }
    }
    /// The kernel the calls are made over.
    pub(crate) fn kernel(&self) -> &SimKernel {
        self.inner.kernel()
    }
    /// The world's clock, which every wait's deadline is read on.
    pub(crate) fn clock(&self) -> &SimClock {
        &self.process.machine.clock
    }
    /// A wait of `os.<call>` begins, as [`SimOs::enter_of`].
    #[track_caller]
    fn enter(&self, call: &'static str, detail: impl FnOnce() -> String) -> io::Result<()> {
        self.enter_of("os", call, detail)
    }
    /// A wait of `<part>.<call>` begins: refused after the world's end (recorded, failing the test);
    /// a fault declared on it fires here, before it waits, journaled with `detail`.
    #[track_caller]
    pub(crate) fn enter_of(&self, part: &'static str, call: &'static str, detail: impl FnOnce() -> String) -> io::Result<()> {
        if self.process.journal.is_closed() {
            let msg = self.process.journal.decline(part, call.to_owned(), super::fs::AFTER_END.to_owned(), Location::caller());
            declined_panic(msg);
            return Err(io::Error::from_raw_os_error(libc::EPERM));
        }
        let since = self.process.machine.since_run_began();
        let entry = format!("{part}.{call}");
        self.process.arrive(&entry, site::current(), None);
        if let Some(f) = self.process.machine.faults.fire(&self.process.name, &entry, site::current(), None, since, None) {
            self.process.journal.record_text(part, call, format!("{} {}", detail(), f.errno_name));
            return Err(io::Error::from_raw_os_error(f.errno));
        }
        Ok(())
    }
}

/// A journal line's descriptor and what a poller watches it for.
fn watched(fd: HostDescriptor<'_>, interest: Interest, token: Token) -> String {
    let name = fd.fd().map_or_else(|_| String::new(), fd_name);
    format!("{name} {interest:?} token {}", token.0)
}

/// Fails the test with a declined call's message, unless the thread is already panicking: then
/// the call is in the record, and the caller answers as if nothing happened.
#[track_caller]
pub(crate) fn declined_panic(msg: String) {
    if !thread::panicking() {
        panic!("{msg}")
    }
}

/// Every call but the waits and the fork guard is the inner typed call, first announcing its
/// journal detail where the typed call's own text gives numbers (a mapping by address and size, a
/// descriptor by the object it names), and guarded so a body that unwinds leaves no call open; the
/// waits and the guard are the world's own, each a world call the allocator leaves out.
impl Os for SimOs {
    type Mapping = LibcMapping<SimKernel>;
    type Fd = LibcFd<SimKernel>;
    type Pidfd = LibcPidfd<SimKernel>;
    type Poller = LibcPoller<SimKernel>;
    type Ring<I: RingIssuer> = SimRing<I>;
    type Completion<'r, I: RingIssuer> = SimCompletion<'r, I>;
    type ForkGuard = SimForkGuard;

    #[track_caller]
    fn mmap_anon(&self, len: usize, prot: Prot, flags: MapFlags) -> io::Result<Self::Mapping> {
        let _call = announce("os.mmap_anon", || format!("{} {} {flags:?}", bytes(len), protection(prot)));
        self.inner.mmap_anon(len, prot, flags)
    }
    #[track_caller]
    fn mmap_anon_at(&self, addr: usize, len: usize, prot: Prot, flags: MapFlags) -> io::Result<Self::Mapping> {
        let _call = announce("os.mmap_anon_at", || format!("{} {} {flags:?}", bytes(len), protection(prot)));
        self.inner.mmap_anon_at(addr, len, prot, flags)
    }
    #[track_caller]
    fn mmap_file(&self, fd: &impl AsDescriptor<Self>, offset: u64, len: usize, prot: Prot, flags: MapFlags) -> io::Result<Self::Mapping> {
        let _call = announce("os.mmap_file", || format!("{} +{offset} {} {} {flags:?}", descriptor(fd), bytes(len), protection(prot)));
        self.inner.mmap_file(&inner_descriptor(fd), offset, len, prot, flags)
    }
    #[track_caller]
    fn munmap(&self, map: Self::Mapping, range: Range<usize>) -> Result<Unmapped<Self::Mapping>, HandBackError<Self::Mapping>> {
        let _call = announce("os.munmap", || on_range(&map, &range));
        self.inner.munmap(map, range)
    }
    #[track_caller]
    fn munmap_adjacent(&self, maps: Vec<Self::Mapping>) -> Result<(), HandBackError<Vec<Self::Mapping>>> {
        let _call = announce("os.munmap_adjacent", || runs(&maps));
        self.inner.munmap_adjacent(maps)
    }
    #[track_caller]
    fn mmap_fixed(
        &self,
        reservation: Self::Mapping,
        range: Range<usize>,
        fd: &impl AsDescriptor<Self>,
        offset: u64,
        prot: Prot,
        flags: MapFlags,
    ) -> Result<Self::Mapping, HandBackError<Vec<Self::Mapping>>> {
        let _call = announce("os.mmap_fixed", || format!("{} {} +{offset}", on_range(&reservation, &range), descriptor(fd)));
        self.inner.mmap_fixed(reservation, range, &inner_descriptor(fd), offset, prot, flags)
    }
    #[track_caller]
    fn mprotect(&self, map: &Self::Mapping, range: Range<usize>, prot: Prot) -> io::Result<()> {
        let _call = announce("os.mprotect", || on_range(map, &range));
        self.inner.mprotect(map, range, prot)
    }
    #[track_caller]
    fn msync(&self, map: &Self::Mapping, range: Range<usize>, flags: MsyncFlags) -> io::Result<()> {
        let _call = announce("os.msync", || on_range(map, &range));
        let at = map.as_ptr().addr() + range.start;
        let len = range.len();
        let r = self.inner.msync(map, range, flags);
        if let Err(e) = &r
            && flags.contains(MsyncFlags::SYNC)
            && let Some(errno) = e.raw_os_error().filter(|e| matches!(*e, libc::EIO | libc::ENOSPC | libc::EDQUOT))
        {
            // A mark that failed would leave the pages for a retry to make durable.
            self.kernel().sync_failed(at, len, errno)?;
        }
        r
    }
    #[track_caller]
    fn mseal(&self, map: &Self::Mapping, range: Range<usize>) -> io::Result<()> {
        let _call = announce("os.mseal", || on_range(map, &range));
        self.inner.mseal(map, range)
    }
    #[track_caller]
    fn madvise(&self, map: &Self::Mapping, range: Range<usize>, advice: Advice) -> io::Result<()> {
        let _call = announce("os.madvise", || on_range(map, &range));
        self.inner.madvise(map, range, advice)
    }
    #[track_caller]
    fn madvise_populate(&self, map: &Self::Mapping, range: Range<usize>, write: bool) -> io::Result<()> {
        let _call = announce("os.madvise_populate", || on_range(map, &range));
        self.inner.madvise_populate(map, range, write)
    }
    #[track_caller]
    fn madvise_hugepage(&self, map: &Self::Mapping, range: Range<usize>, huge: bool) -> io::Result<()> {
        let _call = announce("os.madvise_hugepage", || on_range(map, &range));
        self.inner.madvise_hugepage(map, range, huge)
    }
    #[track_caller]
    fn madvise_collapse(&self, map: &Self::Mapping, range: Range<usize>) -> io::Result<()> {
        let _call = announce("os.madvise_collapse", || on_range(map, &range));
        self.inner.madvise_collapse(map, range)
    }
    #[track_caller]
    fn madvise_guard_install(&self, map: &Self::Mapping, range: Range<usize>) -> io::Result<()> {
        let _call = announce("os.madvise_guard_install", || on_range(map, &range));
        self.inner.madvise_guard_install(map, range)
    }
    #[track_caller]
    fn process_madvise(&self, pidfd: &impl AsDescriptor<Self>, ranges: &[(usize, usize)], advice: ProcessAdvice) -> io::Result<usize> {
        let _call = announce("os.process_madvise", || format!("{} ranges {advice:?}", ranges.len()));
        self.inner.process_madvise(&inner_descriptor(pidfd), ranges, advice)
    }
    #[track_caller]
    unsafe fn process_madvise_discard(&self, pidfd: &impl AsDescriptor<Self>, ranges: &[(usize, usize)], advice: DiscardAdvice) -> io::Result<usize> {
        let _call = announce("os.process_madvise_discard", || format!("{} ranges {advice:?}", ranges.len()));
        // SAFETY: the caller upholds `Os::process_madvise_discard`'s `# Safety`, which is the
        // inner call's.
        unsafe { self.inner.process_madvise_discard(&inner_descriptor(pidfd), ranges, advice) }
    }
    #[track_caller]
    fn mincore(&self, map: &Self::Mapping, range: Range<usize>, out: &mut [u8]) -> io::Result<()> {
        let _call = announce("os.mincore", || on_range(map, &range));
        self.inner.mincore(map, range, out)
    }
    #[track_caller]
    fn pagemap_scan(&self, map: &Self::Mapping, range: Range<usize>, scan: &PageScan) -> io::Result<PageScanReport> {
        let _call = announce("os.pagemap_scan", || on_range(map, &range));
        self.inner.pagemap_scan(map, range, scan)
    }
    #[track_caller]
    fn pagemap_scan_addresses(&self, addresses: Range<usize>, scan: &PageScan) -> io::Result<PageScanReport> {
        let _call = begin_call();
        self.inner.pagemap_scan_addresses(addresses, scan)
    }
    #[track_caller]
    fn procmap_query(&self, address: usize) -> io::Result<Option<Vma>> {
        let _call = begin_call();
        self.inner.procmap_query(address)
    }
    #[track_caller]
    fn mlock(&self, map: &Self::Mapping, range: Range<usize>) -> io::Result<()> {
        let _call = announce("os.mlock", || on_range(map, &range));
        self.inner.mlock(map, range)
    }
    #[track_caller]
    fn mlock2(&self, map: &Self::Mapping, range: Range<usize>, on_fault: bool) -> io::Result<()> {
        let _call = announce("os.mlock2", || on_range(map, &range));
        self.inner.mlock2(map, range, on_fault)
    }
    #[track_caller]
    fn munlock(&self, map: &Self::Mapping, range: Range<usize>) -> io::Result<()> {
        let _call = announce("os.munlock", || on_range(map, &range));
        self.inner.munlock(map, range)
    }
    #[track_caller]
    fn mlock_stack(&self, stack: &ThreadStack, range: Range<usize>) -> io::Result<()> {
        let _call = announce("os.mlock_stack", || on_stack(stack, &range));
        self.inner.mlock_stack(stack, range)
    }
    #[track_caller]
    fn munlock_stack(&self, stack: &ThreadStack, range: Range<usize>) -> io::Result<()> {
        let _call = announce("os.munlock_stack", || on_stack(stack, &range));
        self.inner.munlock_stack(stack, range)
    }
    #[track_caller]
    fn mincore_stack(&self, stack: &ThreadStack, range: Range<usize>, out: &mut [u8]) -> io::Result<()> {
        let _call = announce("os.mincore_stack", || on_stack(stack, &range));
        self.inner.mincore_stack(stack, range, out)
    }
    #[track_caller]
    fn mlockall(&self, flags: MlockAllFlags) -> io::Result<()> {
        let _call = begin_call();
        self.inner.mlockall(flags)
    }
    #[track_caller]
    fn munlockall(&self) -> io::Result<()> {
        let _call = begin_call();
        self.inner.munlockall()
    }
    #[track_caller]
    fn mbind(&self, map: &Self::Mapping, range: Range<usize>, policy: MemPolicy, nodes: &NodeMask, flags: MbindFlags) -> io::Result<()> {
        let _call = announce("os.mbind", || on_range(map, &range));
        self.inner.mbind(map, range, policy, nodes, flags)
    }
    #[track_caller]
    fn set_mempolicy(&self, policy: MemPolicy, flags: MemPolicyFlags, nodes: &NodeMask) -> io::Result<()> {
        let _call = begin_call();
        self.inner.set_mempolicy(policy, flags, nodes)
    }
    #[track_caller]
    fn get_mempolicy(&self) -> io::Result<ThreadMemPolicy> {
        let _call = begin_call();
        self.inner.get_mempolicy()
    }
    #[track_caller]
    fn move_pages(&self, pid: Option<Pid>, pages: &[usize], nodes: Option<&[i32]>, status: &mut [i32], flags: MoveFlags) -> io::Result<()> {
        let _call = announce("os.move_pages", || format!("{} pages{}", pages.len(), if nodes.is_some() { " move" } else { "" }));
        self.inner.move_pages(pid, pages, nodes, status, flags)
    }
    #[track_caller]
    fn memfd_create(&self, name: &CStr, flags: MemfdFlags) -> io::Result<Self::Fd> {
        let _call = announce("os.memfd_create", || format!("{} {flags:?}", name.to_string_lossy()));
        self.inner.memfd_create(name, flags)
    }
    #[track_caller]
    fn add_seals(&self, fd: &impl AsDescriptor<Self>, seals: Seals) -> io::Result<()> {
        let _call = announce("os.add_seals", || format!("{seals:?}"));
        self.inner.add_seals(&inner_descriptor(fd), seals)
    }
    #[track_caller]
    fn get_seals(&self, fd: &impl AsDescriptor<Self>) -> io::Result<Seals> {
        let _call = announce("os.get_seals", String::new);
        self.inner.get_seals(&inner_descriptor(fd))
    }
    #[track_caller]
    fn memfd_secret(&self) -> io::Result<Self::Fd> {
        let _call = begin_call();
        self.inner.memfd_secret()
    }
    #[track_caller]
    fn dup(&self, fd: &impl AsDescriptor<Self>) -> io::Result<Self::Fd> {
        let _call = announce("os.dup", String::new);
        self.inner.dup(&inner_descriptor(fd))
    }
    #[track_caller]
    fn adopt_fd(&self, fd: OwnedFd) -> Result<Self::Fd, HandBackError<OwnedFd>> {
        let _call = announce("os.adopt_fd", || format!("{}", fd.as_raw_fd()));
        self.inner.adopt_fd(fd).inspect(|fd| self.kernel().taken_over(fd.as_fd()))
    }
    #[track_caller]
    fn dup_cloexec(&self, fd: &impl AsDescriptor<Self>) -> io::Result<Self::Fd> {
        let _call = announce("os.dup_cloexec", String::new);
        self.inner.dup_cloexec(&inner_descriptor(fd))
    }
    #[track_caller]
    fn fcntl_getfl(&self, fd: &(impl AsDescriptor<Self> + ?Sized)) -> io::Result<StatusFlags> {
        let _call = announce("os.fcntl_getfl", String::new);
        self.inner.fcntl_getfl(&inner_descriptor(fd))
    }
    #[track_caller]
    fn fcntl_setfl(&self, fd: &(impl AsDescriptor<Self> + ?Sized), flag: StatusFlag, on: bool) -> io::Result<()> {
        let _call = announce("os.fcntl_setfl", || format!("{flag:?} {on}"));
        self.inner.fcntl_setfl(&inner_descriptor(fd), flag, on)
    }
    #[track_caller]
    fn fcntl_getfd(&self, fd: &impl AsDescriptor<Self>) -> io::Result<i32> {
        let _call = announce("os.fcntl_getfd", String::new);
        self.inner.fcntl_getfd(&inner_descriptor(fd))
    }
    #[track_caller]
    fn kcmp_file(&self, a: &impl AsDescriptor<Self>, b: &impl AsDescriptor<Self>) -> io::Result<Ordering> {
        let _call = announce("os.kcmp_file", String::new);
        self.inner.kcmp_file(&inner_descriptor(a), &inner_descriptor(b))
    }
    #[track_caller]
    fn clock_gettime(&self, _clock: WallClockId) -> WallTime {
        // Every wall clock reads the world's, as a read of the world's clock does: no call is
        // made, and none is journaled.
        run::tells_time("os.clock_gettime");
        self.process.machine.clock.wall_now_unobserved()
    }
    #[track_caller]
    fn getpid(&self) -> Pid {
        let _call = begin_call();
        self.inner.getpid()
    }
    #[track_caller]
    fn getppid(&self) -> Pid {
        let _call = begin_call();
        self.inner.getppid()
    }
    #[track_caller]
    fn gettid(&self) -> Tid {
        let _call = begin_call();
        self.inner.gettid()
    }
    #[track_caller]
    fn getpgrp(&self) -> Pgid {
        let _call = begin_call();
        self.inner.getpgrp()
    }
    #[track_caller]
    fn getpgid(&self, pid: Pid) -> io::Result<Pgid> {
        let _call = announce("os.getpgid", || format!("{}", pid.as_raw()));
        self.inner.getpgid(pid)
    }
    #[track_caller]
    fn setpgid(&self, pid: Pid, pgid: Pgid) -> io::Result<()> {
        let _call = announce("os.setpgid", || format!("{} {}", pid.as_raw(), pgid.as_raw()));
        self.inner.setpgid(pid, pgid)
    }
    #[track_caller]
    fn process_exists(&self, pid: Pid) -> io::Result<bool> {
        let _call = announce("os.process_exists", || format!("{}", pid.as_raw()));
        self.inner.process_exists(pid)
    }
    #[track_caller]
    fn prctl_set_pdeathsig(&self, signal: Option<Signal>) -> io::Result<()> {
        let _call = announce("os.prctl_set_pdeathsig", || format!("{signal:?}"));
        self.inner.prctl_set_pdeathsig(signal)
    }
    #[track_caller]
    fn prctl_set_name(&self, name: &CStr) -> io::Result<()> {
        let _call = announce("os.prctl_set_name", || format!("{}", name.to_string_lossy()));
        self.inner.prctl_set_name(name)
    }
    #[track_caller]
    fn umask(&self) -> io::Result<u32> {
        /// The mask a login shell starts a program with.
        const UMASK: u32 = 0o022;
        self.enter("umask", String::new)?;
        self.process.journal.record_text("os", "umask", format!("{UMASK:#05o}"));
        Ok(UMASK)
    }
    #[track_caller]
    fn pidfd_open(&self, pid: Pid) -> io::Result<Self::Pidfd> {
        let _call = announce("os.pidfd_open", || format!("{}", pid.as_raw()));
        self.inner.pidfd_open(pid)
    }
    #[track_caller]
    fn prctl_set_memory_merge(&self, on: bool) -> io::Result<()> {
        let _call = begin_call();
        self.inner.prctl_set_memory_merge(on)
    }
    #[track_caller]
    fn prctl_get_memory_merge(&self) -> io::Result<bool> {
        let _call = begin_call();
        self.inner.prctl_get_memory_merge()
    }
    #[track_caller]
    fn prctl_set_thp_disable(&self, on: bool) -> io::Result<()> {
        let _call = begin_call();
        self.inner.prctl_set_thp_disable(on)
    }
    #[track_caller]
    fn prctl_get_thp_disable(&self) -> io::Result<bool> {
        let _call = begin_call();
        self.inner.prctl_get_thp_disable()
    }
    #[track_caller]
    fn pthread_getattr_np(&self) -> io::Result<ThreadStack> {
        let _call = begin_call();
        self.inner.pthread_getattr_np()
    }
    #[track_caller]
    fn pthread_self(&self) -> Pthread {
        let _call = begin_call();
        self.inner.pthread_self()
    }
    #[track_caller]
    fn uname(&self) -> io::Result<Uname> {
        let _call = begin_call();
        self.inner.uname()
    }
    #[track_caller]
    fn getrlimit(&self, resource: RlimitResource) -> io::Result<Rlimit> {
        let _call = begin_call();
        self.inner.getrlimit(resource)
    }
    #[track_caller]
    fn setrlimit(&self, resource: RlimitResource, limit: Rlimit) -> io::Result<()> {
        let _call = begin_call();
        self.inner.setrlimit(resource, limit)
    }
    #[track_caller]
    fn geteuid(&self) -> u32 {
        let _call = begin_call();
        self.inner.geteuid()
    }
    #[track_caller]
    fn getuid(&self) -> u32 {
        let _call = begin_call();
        self.inner.getuid()
    }
    #[track_caller]
    fn capget(&self) -> io::Result<CapSet> {
        let _call = begin_call();
        self.inner.capget()
    }
    #[track_caller]
    fn sched_setaffinity(&self, pid: Option<Pid>, set: &CpuSet) -> io::Result<()> {
        let _call = announce("os.sched_setaffinity", || format!("{set:?}"));
        self.inner.sched_setaffinity(pid, set)
    }
    #[track_caller]
    fn sched_getaffinity(&self, pid: Option<Pid>) -> io::Result<CpuSet> {
        let _call = announce("os.sched_getaffinity", String::new);
        self.inner.sched_getaffinity(pid)
    }
    #[track_caller]
    fn sched_setscheduler(&self, pid: Option<Pid>, policy: SchedPolicy, priority: i32) -> io::Result<()> {
        let _call = announce("os.sched_setscheduler", || format!("{policy:?} {priority}"));
        self.inner.sched_setscheduler(pid, policy, priority)
    }
    #[track_caller]
    fn sched_getscheduler(&self, pid: Option<Pid>) -> io::Result<SchedPolicy> {
        let _call = announce("os.sched_getscheduler", String::new);
        self.inner.sched_getscheduler(pid)
    }
    #[track_caller]
    fn sched_getcpu(&self) -> io::Result<u32> {
        let _call = begin_call();
        self.inner.sched_getcpu()
    }
    #[track_caller]
    fn setpriority(&self, pid: Option<Pid>, nice: i32) -> io::Result<()> {
        let _call = announce("os.setpriority", || format!("{nice}"));
        self.inner.setpriority(pid, nice)
    }
    #[track_caller]
    fn page_size(&self) -> NonZeroUsize {
        let _call = begin_call();
        self.inner.page_size()
    }
    #[track_caller]
    fn cpu_features(&self) -> CpuFeatures {
        let _call = begin_call();
        self.inner.cpu_features()
    }
    #[track_caller]
    fn report_leak(&self, what: &'static str, why: fmt::Arguments<'_>) {
        let _world = WorldCall::enter();
        self.process.journal.report_leak(ReportedLeak::new(what, why.to_string(), Location::caller()));
    }
    #[track_caller]
    fn futex_wait_by(&self, word: &AtomicU32, expected: u32, deadline: Timestamp) -> Option<WaitEnd> {
        let _world = WorldCall::enter();
        self.wait_masked(word, expected, Mask::Any, deadline)
    }
    #[track_caller]
    fn futex_wake(&self, word: &AtomicU32, n: u32) -> u32 {
        let _world = WorldCall::enter();
        self.wake_masked(word, n, Mask::Any)
    }
    #[track_caller]
    fn futex_wait_bitset_by(&self, word: &AtomicU32, expected: u32, mask: NonZeroU32, deadline: Timestamp) -> io::Result<Option<WaitEnd>> {
        let _world = WorldCall::enter();
        Ok(self.wait_masked(word, expected, Mask::Bits(mask), deadline))
    }
    #[track_caller]
    fn futex_wake_bitset(&self, word: &AtomicU32, n: u32, mask: NonZeroU32) -> io::Result<u32> {
        let _world = WorldCall::enter();
        Ok(self.wake_masked(word, n, Mask::Bits(mask)))
    }
    #[track_caller]
    fn spin_wait_by(&self, word: &AtomicU32, expected: u32, deadline: Timestamp) -> Option<u32> {
        let _world = WorldCall::enter();
        self.spin("spin_wait_by", &[Watched::U32(word)], deadline, || {
            Some(word.load(atomic::Ordering::Acquire)).filter(|v| *v != expected)
        })
    }
    #[track_caller]
    fn spin_wait64_by(&self, word: &AtomicU64, expected: u64, deadline: Timestamp) -> Option<u64> {
        let _world = WorldCall::enter();
        self.spin("spin_wait64_by", &[Watched::U64(word)], deadline, || {
            Some(word.load(atomic::Ordering::Acquire)).filter(|v| *v != expected)
        })
    }
    #[track_caller]
    fn spin_until_by<T>(&self, watch: &[Watched<'_>], deadline: Timestamp, done: impl FnMut() -> Option<T>) -> Option<T> {
        let _world = WorldCall::enter();
        self.spin("spin_until_by", watch, deadline, done)
    }
    #[track_caller]
    fn poller_create(&self) -> io::Result<Self::Poller> {
        let _call = begin_call();
        self.inner.poller_create()
    }
    #[track_caller]
    fn poller_add(&self, p: &Self::Poller, fd: &(impl AsDescriptor<Self> + ?Sized), interest: Interest, token: Token) -> io::Result<()> {
        let _call = announce("os.poller_add", || watched(fd.as_descriptor(), interest, token));
        self.inner.poller_add(p, &inner_descriptor(fd), interest, token)
    }
    #[track_caller]
    fn poller_modify(&self, p: &Self::Poller, fd: &(impl AsDescriptor<Self> + ?Sized), interest: Interest, token: Token) -> io::Result<()> {
        let _call = announce("os.poller_modify", || watched(fd.as_descriptor(), interest, token));
        self.inner.poller_modify(p, &inner_descriptor(fd), interest, token)
    }
    #[track_caller]
    fn poller_delete(&self, p: &Self::Poller, fd: &(impl AsDescriptor<Self> + ?Sized)) -> io::Result<()> {
        let _call = announce("os.poller_delete", || fd.as_descriptor().fd().map_or_else(|_| String::new(), fd_name));
        self.inner.poller_delete(p, &inner_descriptor(fd))
    }
    #[track_caller]
    fn poller_wait<'e>(&self, p: &Self::Poller, events: &'e mut [Event]) -> io::Result<Option<&'e [Event]>> {
        let _world = WorldCall::enter();
        run::look("os.poller_wait", || self.poller_waited("poller_wait", p, events, None).transpose()).transpose()
    }
    #[track_caller]
    fn poller_wait_by<'e>(&self, p: &Self::Poller, events: &'e mut [Event], deadline: Timestamp) -> io::Result<Option<&'e [Event]>> {
        let _world = WorldCall::enter();
        self.poller_waited("poller_wait_by", p, events, Some(deadline))
    }
    #[track_caller]
    fn poll(&self, entries: &mut [PollEntry<'_, Self>]) -> io::Result<Option<NonZeroUsize>> {
        let _world = WorldCall::enter();
        run::answered(self.poll_until("poll", entries, None))
    }
    #[track_caller]
    fn poll_by(&self, entries: &mut [PollEntry<'_, Self>], deadline: Timestamp) -> io::Result<Option<NonZeroUsize>> {
        let _world = WorldCall::enter();
        self.poll_until("poll_by", entries, Some(deadline))
    }
    #[track_caller]
    unsafe fn clone_vm(&self, body: extern "C" fn(*mut c_void) -> c_int, arg: *mut c_void, stack: &Self::Mapping, flags: CloneVm) -> io::Result<Pid> {
        let _call = announce("os.clone_vm", || format!("{flags:?} stack {:#x}+{}", stack.as_ptr().addr(), stack.len()));
        // SAFETY: the caller upholds `Os::clone_vm`'s `# Safety`, which is the inner call's.
        unsafe { self.inner.clone_vm(body, arg, stack, flags) }
    }
    #[track_caller]
    fn waitpid_wall(&self, pid: Pid) -> io::Result<Option<ExitStatus>> {
        let _call = begin_call();
        self.inner.waitpid_wall(pid)
    }
    #[track_caller]
    fn waitpid_wall_by(&self, pid: Pid, deadline: Timestamp) -> io::Result<Option<ExitStatus>> {
        let _world = WorldCall::enter();
        self.wait_helper(pid, deadline)
    }
    #[track_caller]
    unsafe fn iommufd_option(&self, iommufd: &impl AsDescriptor<Self>, option: IommuOption, object_id: u32, set: Option<u64>) -> io::Result<u64> {
        let _call = announce("os.iommufd_option", || format!("{option:?} object {object_id} set {set:?}"));
        // SAFETY: the caller upholds `Os::iommufd_option`'s `# Safety`, which is the inner call's.
        unsafe { self.inner.iommufd_option(&inner_descriptor(iommufd), option, object_id, set) }
    }
    #[track_caller]
    unsafe fn iommufd_iova_ranges(&self, iommufd: &impl AsDescriptor<Self>, ioas_id: u32) -> io::Result<IovaRanges> {
        let _call = announce("os.iommufd_iova_ranges", || format!("ioas {ioas_id}"));
        // SAFETY: the caller upholds `Os::iommufd_iova_ranges`'s `# Safety`, which is the inner
        // call's.
        unsafe { self.inner.iommufd_iova_ranges(&inner_descriptor(iommufd), ioas_id) }
    }
    #[track_caller]
    unsafe fn iommufd_map(&self, iommufd: &impl AsDescriptor<Self>, ioas_id: u32, map: &Self::Mapping, range: Range<usize>, iova: u64, flags: IoasMapFlags) -> io::Result<u64> {
        let _call = announce("os.iommufd_map", || {
            format!("ioas {ioas_id} {:#x} [{:#x}..{:#x}] iova {iova:#x} {flags:?}", map.as_ptr().addr(), range.start, range.end)
        });
        // SAFETY: the caller upholds `Os::iommufd_map`'s `# Safety`, which is the inner call's.
        unsafe { self.inner.iommufd_map(&inner_descriptor(iommufd), ioas_id, map, range, iova, flags) }
    }
    #[track_caller]
    unsafe fn iommufd_unmap(&self, iommufd: &impl AsDescriptor<Self>, ioas_id: u32, iova: u64, length: u64) -> io::Result<u64> {
        let _call = announce("os.iommufd_unmap", || format!("ioas {ioas_id} iova {iova:#x}+{length}"));
        // SAFETY: the caller upholds `Os::iommufd_unmap`'s `# Safety`, which is the inner call's.
        unsafe { self.inner.iommufd_unmap(&inner_descriptor(iommufd), ioas_id, iova, length) }
    }
    #[track_caller]
    unsafe fn dfl_port_dma_map(&self, port: &impl AsDescriptor<Self>, map: &Self::Mapping, range: Range<usize>) -> io::Result<u64> {
        let _call = announce("os.dfl_port_dma_map", || format!("{:#x} [{:#x}..{:#x}]", map.as_ptr().addr(), range.start, range.end));
        // SAFETY: the caller upholds `Os::dfl_port_dma_map`'s `# Safety`, which is the inner call's.
        unsafe { self.inner.dfl_port_dma_map(&inner_descriptor(port), map, range) }
    }
    #[track_caller]
    unsafe fn dfl_port_dma_unmap(&self, port: &impl AsDescriptor<Self>, iova: u64) -> io::Result<()> {
        let _call = announce("os.dfl_port_dma_unmap", || format!("iova {iova:#x}"));
        // SAFETY: the caller upholds `Os::dfl_port_dma_unmap`'s `# Safety`, which is the inner
        // call's.
        unsafe { self.inner.dfl_port_dma_unmap(&inner_descriptor(port), iova) }
    }
    counters::counter_calls!();
    sharing::sharing_calls!();
    ring::ring_calls!();

    #[track_caller]
    fn fork_guard(&self) -> SimForkGuard {
        let _world = WorldCall::enter();
        SimForkGuard::new(&self.process)
    }
}

/// A journal line's range of mapping `map`: `0x7f…+16KiB [0x0..0x1000]`.
fn on_range(map: &LibcMapping<SimKernel>, range: &Range<usize>) -> String {
    format!("{:#x}+{} [{:#x}..{:#x}]", map.as_ptr().addr(), bytes(map.len()), range.start, range.end)
}

/// A journal line's range of a thread's stack: `0x7f… [0x0..0x1000]`.
fn on_stack(stack: &ThreadStack, range: &Range<usize>) -> String {
    format!("{:#x} [{:#x}..{:#x}]", stack.addr, range.start, range.end)
}

/// A journal line's runs given back together: `2 runs 0x7f…+12KiB`.
fn runs(maps: &[LibcMapping<SimKernel>]) -> String {
    let total: usize = maps.iter().map(Mapping::len).sum();
    let first = maps.first().map_or(0, |m| m.as_ptr().addr());
    format!("{} runs {first:#x}+{}", maps.len(), bytes(total))
}

/// A journal line's name of a descriptor: the object it names (`/memfd:orders (deleted)`).
pub(crate) fn descriptor<R: AsDescriptor<SimOs> + ?Sized>(r: &R) -> String {
    r.as_descriptor().fd().map_or_else(|_| String::new(), fd_name)
}
