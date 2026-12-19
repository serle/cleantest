//! What the model's kernel keeps per process (its PID, limits, locked and pinned bytes, its
//! threads' affinities and policies, memory flags), and the [`Model`] a call answers from: the process and its machine,
//! both locked, the machine first.

use core::ops::{Deref, DerefMut};
use std::{
    collections::BTreeMap,
    io, process,
    string::String,
    sync::{MutexGuard, PoisonError},
};

use cleantest_machine::{self as m, Credentials, PidMap, ProcessView, Rlimits};
use worldports::{CpuSet, MemPolicy, MemPolicyFlags, NodeMask, Pgid, Pid, Prot, Rlimit, RlimitResource, SchedPolicy, ThreadMemPolicy};

use super::{
    LiveMapping, MappingBacking,
    host::{State, err},
};
use crate::{Process, world::started_affinity};
use cleantest_process::{clock_block::MAX_PARTICIPANTS, kernel};

/// One process's own state in the model's kernel.
pub(crate) struct ProcessState {
    /// This process's model PID: the test process's is the map's first; a child's is the one its
    /// parent reserved for it.
    own: u32,
    /// Its threads other than its main one, by model TID: a range of their own, apart from every
    /// participant's PID, so a thread never takes a participant's PID or its reuse.
    threads: PidMap,
    /// Its resource limits: the machine's, until it sets one.
    limits: Rlimits,
    /// Bytes it holds locked (`VmLck`).
    pub(crate) locked: u64,
    /// Bytes device registrations hold pinned (`VmPin`).
    pinned: u64,
    /// The real TID of its first thread, the one its PID names.
    first: i32,
    /// The threads' affinities, by real TID, of those that set or started with one.
    affinity: BTreeMap<i32, m::CpuList>,
    /// The affinity its threads start with when no other is known: its starter's; `None` is the
    /// CPUs its cgroup allows.
    started_with: Option<m::CpuList>,
    /// The calling threads' scheduling policies and priorities, by real TID.
    sched: BTreeMap<i32, (SchedPolicy, i32)>,
    /// The threads' nice values, by real TID.
    nice: BTreeMap<i32, i32>,
    /// The threads' memory policies, by real TID.
    mempolicy: BTreeMap<i32, ThreadMemPolicy>,
    /// The process that forked this one, when it is a copy of the test process.
    parent: Option<u32>,
    /// The process group it was moved to, when not its own.
    pub(crate) group: Option<Pgid>,
    /// `PR_SET_MEMORY_MERGE`.
    pub(crate) memory_merge: bool,
    /// `PR_SET_THP_DISABLE`.
    pub(crate) thp_disable: bool,
    /// Huge-page mapping bytes (`HugetlbPages`).
    pub(crate) hugetlb_bytes: u64,
    /// The first call that changed state a child inherits or sees on Linux (an rlimit, the
    /// affinity, a scheduling policy, a nice value, a memory policy, a `prctl` flag, a modelled
    /// machine file, a crash), which a child's world, starting from the default machine, does not copy.
    pub(crate) changed: Option<&'static str>,
}

/// A traits scheduling policy as the machine's.
fn policy(p: SchedPolicy) -> m::SchedPolicy {
    match p {
        SchedPolicy::Fifo => m::SchedPolicy::Fifo,
        SchedPolicy::RoundRobin => m::SchedPolicy::Rr,
        SchedPolicy::Batch => m::SchedPolicy::Batch,
        SchedPolicy::Idle => m::SchedPolicy::Idle,
        _ => m::SchedPolicy::Other,
    }
}
/// A `CpuSet` as the machine's list.
fn cpus(set: &CpuSet) -> m::CpuList {
    let mut l = m::CpuList::new();
    for c in set.cpus() {
        l.insert(c);
    }
    l
}

/// The first model TID the test process gives its own threads: past every participant's PID (from
/// 4100, one per life, at most `PID_LIVES` of them) and below every child's range.
const TEST_TIDS: u32 = 1 << 19;
/// The first model TID a child gives its own threads: past the test process's range. Model TIDs
/// stay below the kernel's `PID_MAX_LIMIT` (2^22).
const CHILD_TIDS: u32 = 1 << 20;
/// The model TIDs each range past the test process's holds: one range per clock slot for the
/// children, then one per model PID for the processes beside the test's, so two processes'
/// threads never share a TID.
const TIDS_PER_RANGE: u32 = 1 << 12;

/// The first model TID of range `n` past the test process's.
fn tid_range(n: usize) -> u32 {
    CHILD_TIDS.saturating_add(u32::try_from(n).expect("invariant: a range index fits in u32").saturating_mul(TIDS_PER_RANGE))
}

/// A model PID or TID as a `Pid`.
fn model(raw: u32) -> Pid {
    Pid::from_raw(i32::try_from(raw).expect("invariant: model PIDs and TIDs are below 2^22")).expect("invariant: model PIDs and TIDs are positive")
}

/// The calling thread's real TID.
fn tid() -> i32 {
    kernel::gettid()
}

/// A contract rlimit resource as the machine's: `EINVAL` for one the machine does not model, as
/// the kernel answers an unknown resource.
fn resource(r: RlimitResource) -> io::Result<m::Resource> {
    Ok(match r {
        RlimitResource::Memlock => m::Resource::Memlock,
        RlimitResource::Rtprio => m::Resource::Rtprio,
        RlimitResource::Nice => m::Resource::Nice,
        RlimitResource::Stack => m::Resource::Stack,
        RlimitResource::Nofile => m::Resource::Nofile,
        RlimitResource::As => m::Resource::As,
        RlimitResource::Core => m::Resource::Core,
        _ => return Err(io::Error::from_raw_os_error(libc::EINVAL)),
    })
}
fn limit(l: m::Limit) -> Option<u64> {
    l.value()
}
fn mlimit(v: Option<u64>) -> m::Limit {
    v.map_or(m::Limit::Infinity, m::Limit::Value)
}
impl ProcessState {
    /// The test process, registered as the first participant of `machine`.
    pub(crate) fn first(machine: &mut m::Machine) -> Self {
        let own = machine.pids_mut().register(process::id(), 0);
        Self::with(own, TEST_TIDS, machine)
    }
    /// A child process whose parent reserved it the model PID `own`, joined to its world at clock
    /// slot `slot`.
    pub(crate) fn child(own: u32, slot: usize, machine: &m::Machine) -> Self {
        Self::with(own, tid_range(slot), machine)
    }
    /// A process beside the one that made `machine`, whose reserved model PID is `own`, started by
    /// a thread whose affinity is `started_with`.
    pub(crate) fn beside(own: u32, machine: &m::Machine, started_with: Option<m::CpuList>) -> Self {
        let first = machine.pids().lives().next().map_or(own, |(_, first, _)| first);
        Self {
            started_with,
            ..Self::with(own, tid_range(MAX_PARTICIPANTS + (own - first) as usize), machine)
        }
    }
    fn with(own: u32, first_tid: u32, machine: &m::Machine) -> Self {
        Self {
            own,
            threads: PidMap::with_first(first_tid),
            limits: machine.rlimits().clone(),
            locked: 0,
            pinned: 0,
            first: tid(),
            affinity: BTreeMap::new(),
            started_with: None,
            sched: BTreeMap::new(),
            nice: BTreeMap::new(),
            mempolicy: BTreeMap::new(),
            parent: None,
            group: None,
            memory_merge: false,
            thp_disable: false,
            hugetlb_bytes: 0,
            changed: None,
        }
    }
    /// This process's model PID.
    pub(crate) fn getpid(&self) -> Pid {
        model(self.own)
    }
    /// The model PID of the parent: 1, the harness, for the test process.
    pub(crate) fn getppid(&self) -> Pid {
        self.parent.map_or(Pid::INIT, model)
    }
    /// The calling thread's model TID: the PID on the main thread, else the thread's own entry
    /// in the PID map, registered at its first ask.
    pub(crate) fn gettid(&mut self) -> Pid {
        let t = tid().cast_unsigned();
        if t == process::id() {
            return self.getpid();
        }
        let tid = match self.threads.model_of(t) {
            Some(p) => p,
            None => {
                // Another thread may name this one from now on.
                if let Some(mask) = started_affinity() {
                    self.affinity.entry(t.cast_signed()).or_insert(mask);
                }
                self.threads.register(t, 0)
            }
        };
        model(tid)
    }
    /// Makes the calling thread the process's first, with the affinity of the one it was.
    pub(crate) fn begins_here(&mut self) {
        let mask = self.affinity_of(self.first);
        self.first = tid();
        if let Some(mask) = mask {
            self.affinity.insert(self.first, mask);
        }
    }
    /// The real TID of the thread `named`, or of the calling one; `ESRCH` when the process has none
    /// by that TID.
    pub(crate) fn thread_named(&self, named: Option<Pid>) -> io::Result<i32> {
        let Some(named) = named else { return Ok(tid()) };
        if named == self.getpid() {
            return Ok(self.first);
        }
        let real = self.threads.real_of(named.as_raw().cast_unsigned());
        real.map(u32::cast_signed).ok_or_else(|| io::Error::from_raw_os_error(libc::ESRCH))
    }
    /// The affinity of the calling thread, which what it starts inherits; `None` when neither it nor
    /// what started it set one.
    pub(crate) fn own_affinity(&self) -> Option<m::CpuList> {
        self.affinity_of(tid())
    }
    fn affinity_of(&self, real: i32) -> Option<m::CpuList> {
        let started = || if real == tid() { started_affinity() } else { None };
        self.affinity.get(&real).cloned().or_else(started).or_else(|| self.started_with.clone())
    }
    /// Whether `tid` names a thread of this process that a call has named or asked its own TID.
    pub(crate) fn has_thread(&self, tid: i32) -> bool {
        tid == self.getpid().as_raw() || self.threads.real_of(tid.cast_unsigned()).is_some()
    }
    /// The affinity of each thread a call has named or that asked its own TID, by model TID.
    fn threads_allowed(&self) -> BTreeMap<u32, Option<m::CpuList>> {
        self.threads.lives().map(|(real, model, _)| (model, self.affinity_of(real.cast_signed()))).collect()
    }
    pub(crate) fn getrlimit(&self, r: RlimitResource) -> io::Result<Rlimit> {
        let l = self.limits.get(resource(r)?);
        Ok(Rlimit {
            soft: limit(l.soft),
            hard: limit(l.hard),
        })
    }
    pub(crate) fn getscheduler(&self) -> SchedPolicy {
        self.sched.get(&tid()).map_or(SchedPolicy::Other, |(p, _)| *p)
    }
    /// Gives back `sub` pinned bytes.
    pub(crate) fn unpin_bytes(&mut self, sub: u64) {
        self.pinned = self.pinned.saturating_sub(sub);
    }
    /// Gives back `sub` locked bytes.
    pub(crate) fn unlock_bytes(&mut self, sub: u64) {
        self.locked = self.locked.saturating_sub(sub);
    }
    pub(crate) fn get_mempolicy(&self) -> ThreadMemPolicy {
        self.mempolicy.get(&tid()).cloned().unwrap_or_default()
    }
    /// The node a page is on: the first node of the thread's policy, else node 0.
    pub(crate) fn node_of_page(&self) -> i32 {
        self.get_mempolicy().nodes.nodes().first().map_or(0, |&n| i32::try_from(n).unwrap_or(0))
    }
}

/// One process and its machine, both locked: what a modelled call answers from. It reads as the
/// machine's [`State`], with the process's beside it.
pub(crate) struct Model<'a> {
    host: MutexGuard<'a, State>,
    pub(crate) own: MutexGuard<'a, ProcessState>,
}

impl Deref for Model<'_> {
    type Target = State;
    fn deref(&self) -> &State {
        &self.host
    }
}

impl DerefMut for Model<'_> {
    fn deref_mut(&mut self) -> &mut State {
        &mut self.host
    }
}

impl Process {
    /// The process's own state, locked. Never taken before the machine's by a call that needs
    /// both: that is [`model`](Self::model).
    pub(crate) fn state(&self) -> MutexGuard<'_, ProcessState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// The machine and the process, locked in that order.
    pub(crate) fn model(&self) -> Model<'_> {
        let host = self.machine.host.lock();
        Model { host, own: self.state() }
    }
}

/// The model's answers to the calls that read or change the process's own state, each named
/// after its call as the machine's are.
impl Model<'_> {
    /// The process's limits with the machine user's capabilities, for the kernel's checks.
    fn credentials(&self) -> Credentials<'_> {
        Credentials {
            caps: self.host.machine.caps(),
            limits: &self.own.limits,
        }
    }
    /// Makes this the forked child `model` of the process it was, whose thread `by` forked: its one
    /// thread, with that one's affinity.
    pub(crate) fn became(&mut self, model: u32, by: Pid) {
        let mask = self.own.thread_named(Some(by)).ok().and_then(|real| self.own.affinity_of(real));
        self.own.first = tid();
        self.own.affinity = mask.map(|mask| (tid(), mask)).into_iter().collect();
        // A group is inherited, and the parent led its own.
        let group = self.own.group.unwrap_or_else(|| Pgid::led_by(self.own.getpid()));
        self.own.group = Some(group);
        self.own.parent = Some(self.own.own);
        self.own.own = model;
        self.host.machine.pids_mut().bind(model, process::id());
    }
    pub(crate) fn setrlimit(&mut self, r: RlimitResource, l: Rlimit) -> io::Result<()> {
        let new = m::Rlimit {
            soft: mlimit(l.soft),
            hard: mlimit(l.hard),
        };
        let caps = self.host.machine.caps();
        self.own.limits.set(resource(r)?, new, caps).map_err(err)?;
        self.own.changed.get_or_insert("os.setrlimit");
        Ok(())
    }
    /// Charges `add` locked bytes against `RLIMIT_MEMLOCK` (`CAP_IPC_LOCK` passes).
    pub(crate) fn lock_bytes(&mut self, add: u64) -> io::Result<()> {
        self.credentials().check_mlock(self.own.locked, add).map_err(err)?;
        self.own.locked = self.own.locked.saturating_add(add);
        Ok(())
    }
    /// Charges `add` pinned bytes against `RLIMIT_MEMLOCK` (`CAP_IPC_LOCK` passes), as
    /// `ib_umem_get` charges `pinned_vm`.
    pub(crate) fn pin_bytes(&mut self, add: u64) -> io::Result<()> {
        self.credentials().check_mlock(self.own.pinned, add).map_err(err)?;
        self.own.pinned = self.own.pinned.saturating_add(add);
        Ok(())
    }
    pub(crate) fn setaffinity(&mut self, thread: Option<Pid>, set: &CpuSet) -> io::Result<()> {
        let thread = self.own.thread_named(thread)?;
        let want = cpus(set);
        let allowed = want.intersection(&self.host.machine.allowed_cpus());
        self.host.machine.check_affinity(&want).map_err(err)?;
        self.own.affinity.insert(thread, allowed);
        self.own.changed.get_or_insert("os.sched_setaffinity");
        Ok(())
    }
    pub(crate) fn getaffinity(&self, thread: Option<Pid>) -> io::Result<CpuSet> {
        let own = self.own.affinity_of(self.own.thread_named(thread)?);
        Ok(CpuSet::of(own.unwrap_or_else(|| self.host.machine.allowed_cpus()).iter()))
    }
    /// The CPU the calling thread runs on: the first of its affinity.
    pub(crate) fn getcpu(&self) -> u32 {
        let own = self.own.own_affinity();
        own.unwrap_or_else(|| self.host.machine.allowed_cpus()).iter().next().unwrap_or(0)
    }
    pub(crate) fn setscheduler(&mut self, p: SchedPolicy, prio: i32) -> io::Result<()> {
        let range = if p.real_time() { 1..=99 } else { 0..=0 };
        if !range.contains(&prio) {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        }
        self.credentials().check_sched_setscheduler(policy(p), prio.cast_unsigned()).map_err(err)?;
        self.own.sched.insert(tid(), (p, prio));
        self.own.changed.get_or_insert("os.sched_setscheduler");
        Ok(())
    }
    pub(crate) fn setpriority(&mut self, nice: i32) -> io::Result<()> {
        let nice = nice.clamp(-20, 19);
        let current = self.own.nice.get(&tid()).copied().unwrap_or(0);
        self.credentials().check_setpriority(current, nice).map_err(err)?;
        self.own.nice.insert(tid(), nice);
        self.own.changed.get_or_insert("os.setpriority");
        Ok(())
    }
    /// `set_mempolicy`, with the kernel's checks of the mode flags (`sanitize_mpol_flags` and
    /// `mpol_new` in `mm/mempolicy.c`): a `Default` policy drops its flags, as the kernel stores
    /// none for it.
    pub(crate) fn set_mempolicy(&mut self, p: MemPolicy, flags: MemPolicyFlags, nodes: &NodeMask) -> io::Result<()> {
        let einval = || io::Error::from_raw_os_error(libc::EINVAL);
        let placed = MemPolicyFlags::STATIC_NODES | MemPolicyFlags::RELATIVE_NODES;
        if flags.contains(placed) {
            return Err(einval());
        }
        if flags.contains(MemPolicyFlags::NUMA_BALANCING) && !matches!(p, MemPolicy::Bind | MemPolicy::PreferredMany) {
            return Err(einval());
        }
        // `Preferred` over no node is `Local`, which takes no node to place.
        let p = if p == MemPolicy::Preferred && nodes.nodes().is_empty() { MemPolicy::Local } else { p };
        if p == MemPolicy::Local && flags.bits() & placed.bits() != 0 {
            return Err(einval());
        }
        if !matches!(p, MemPolicy::Default | MemPolicy::Local) {
            self.nodes(nodes)?;
        }
        let policy = if p == MemPolicy::Default {
            ThreadMemPolicy::default()
        } else {
            let nodes = if p == MemPolicy::Local { NodeMask::default() } else { nodes.clone() };
            ThreadMemPolicy { policy: p, flags, nodes }
        };
        self.own.mempolicy.insert(tid(), policy);
        self.own.changed.get_or_insert("os.set_mempolicy");
        Ok(())
    }
    /// The process as the machine's projections show it.
    pub(crate) fn view(&self) -> ProcessView {
        ProcessView {
            pid: self.own.getpid().as_raw().cast_unsigned(),
            locked_bytes: self.own.locked,
            pinned_bytes: self.own.pinned,
            hugetlb_bytes: self.own.hugetlb_bytes,
            rlimits: Some(self.own.limits.clone()),
            cpus_allowed: self.own.affinity_of(self.own.first),
            threads_allowed: self.own.threads_allowed(),
            ..ProcessView::default()
        }
    }
    /// The model's THP mode allows a collapse.
    pub(crate) fn allows_thp(&self) -> bool {
        !matches!(self.host.machine.thp().enabled, m::ThpMode::Never) && !self.own.thp_disable
    }
    /// A file of the model's `/proc`, `/sys` or `/dev`, for the process.
    pub(crate) fn project(&mut self, path: &str, mappings: &[LiveMapping]) -> Option<m::Projection> {
        let mut view = self.view();
        if path.starts_with("/proc/thread-self") {
            let caller = self.own.gettid().as_raw().cast_unsigned();
            view.threads_allowed = self.own.threads_allowed();
            view.thread = Some(caller);
        }
        view.mappings = mappings.iter().map(vm_area).collect();
        self.host.over(path, self.host.machine.project(path, &view))
    }
    /// The machine's crash and reboot: a new boot, the pools back to their declared
    /// state, the runtime knobs back to the declaration. The test process survives it holding
    /// nothing of the machine (the crash is refused otherwise).
    pub(crate) fn reboot(&mut self) {
        // A child on Linux sees the new boot: its boot id, and the knobs and pools reset.
        self.own.changed.get_or_insert("w.machine().crash()");
        self.host.reboot();
        self.own.limits = self.host.machine.rlimits().clone();
        self.own.hugetlb_bytes = 0;
        self.own.locked = 0;
    }
    /// A write to a modelled file.
    pub(crate) fn write(&mut self, path: &str, bytes: &[u8]) -> io::Result<usize> {
        let view = self.view();
        let n = self.host.machine.write(path, bytes, &view).map_err(err)?;
        self.own.changed.get_or_insert("a write to a modelled machine file (`/proc/sys`, `/sys`)");
        Ok(n)
    }
}

/// A recorded mapping as `maps` and `smaps` show it: a file's mapping shared, anonymous memory
/// private. The model does not track a lock per mapping, so none shows locked (`VmLck` in
/// `status` holds the process's count).
fn vm_area(i: &LiveMapping) -> m::VmArea {
    let (name, file) = match &i.backing {
        MappingBacking::Anon => (String::new(), (0, 0)),
        MappingBacking::File { dev, ino, name } => (name.clone(), (*dev, *ino)),
    };
    m::VmArea {
        start: i.addr,
        end: i.addr + i.len,
        read: i.prot.contains(Prot::READ),
        write: i.prot.contains(Prot::WRITE),
        exec: i.prot.contains(Prot::EXEC),
        shared: file != (0, 0),
        name,
        file,
        locked: false,
        huge_page: i.huge_page,
    }
}
