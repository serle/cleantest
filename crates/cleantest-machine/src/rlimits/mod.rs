//! Resource limits, capabilities, and the kernel's rules that decide calls by them.

mod caps;
#[cfg(test)]
mod tests;

pub use caps::{Cap, CapSet, ParseCapError};

use std::{collections::BTreeMap, fmt};

use crate::errno::Errno;

/// A limit value: a number, or none (`unlimited` in `/proc/self/limits`, `max` in a cgroup file).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Limit {
    /// A finite limit.
    Value(u64),
    /// No limit (`RLIM_INFINITY`, a cgroup's `max`).
    Infinity,
}

impl Limit {
    /// Returns `true` when `amount` stays within the limit.
    #[must_use]
    pub const fn allows(self, amount: u64) -> bool {
        match self {
            Self::Value(v) => amount <= v,
            Self::Infinity => true,
        }
    }

    /// Returns the finite value, or `None` for no limit.
    #[must_use]
    pub const fn value(self) -> Option<u64> {
        match self {
            Self::Value(v) => Some(v),
            Self::Infinity => None,
        }
    }
}

/// A soft and a hard limit, as `getrlimit` answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Rlimit {
    /// The soft limit (the one enforced).
    pub soft: Limit,
    /// The hard limit (the ceiling for the soft one).
    pub hard: Limit,
}

impl Rlimit {
    /// Returns the limit with equal soft and hard values.
    #[must_use]
    pub const fn both(limit: Limit) -> Self {
        Self { soft: limit, hard: limit }
    }

    /// Returns a limit of `soft` and `hard` finite values.
    #[must_use]
    pub const fn values(soft: u64, hard: u64) -> Self {
        Self {
            soft: Limit::Value(soft),
            hard: Limit::Value(hard),
        }
    }
}

impl From<Limit> for Rlimit {
    fn from(limit: Limit) -> Self {
        Self::both(limit)
    }
}

/// A resource `getrlimit` names, in the kernel's order (`RLIMIT_CPU` = 0 … `RLIMIT_RTTIME` = 15).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Resource {
    /// `RLIMIT_CPU`, seconds.
    Cpu,
    /// `RLIMIT_FSIZE`, bytes.
    Fsize,
    /// `RLIMIT_DATA`, bytes.
    Data,
    /// `RLIMIT_STACK`, bytes.
    Stack,
    /// `RLIMIT_CORE`, bytes.
    Core,
    /// `RLIMIT_RSS`, bytes.
    Rss,
    /// `RLIMIT_NPROC`, processes.
    Nproc,
    /// `RLIMIT_NOFILE`, files.
    Nofile,
    /// `RLIMIT_MEMLOCK`, bytes.
    Memlock,
    /// `RLIMIT_AS`, bytes.
    As,
    /// `RLIMIT_LOCKS`, locks.
    Locks,
    /// `RLIMIT_SIGPENDING`, signals.
    Sigpending,
    /// `RLIMIT_MSGQUEUE`, bytes.
    Msgqueue,
    /// `RLIMIT_NICE`, a nice ceiling as `20 − nice`.
    Nice,
    /// `RLIMIT_RTPRIO`, a real-time priority.
    Rtprio,
    /// `RLIMIT_RTTIME`, microseconds.
    Rttime,
}

impl Resource {
    /// Every resource, in the kernel's order.
    pub const ALL: [Self; 16] = [
        Self::Cpu,
        Self::Fsize,
        Self::Data,
        Self::Stack,
        Self::Core,
        Self::Rss,
        Self::Nproc,
        Self::Nofile,
        Self::Memlock,
        Self::As,
        Self::Locks,
        Self::Sigpending,
        Self::Msgqueue,
        Self::Nice,
        Self::Rtprio,
        Self::Rttime,
    ];

    /// Returns the row name and unit `/proc/self/limits` shows (`"Max locked memory"`, `"bytes"`).
    #[must_use]
    pub const fn row(self) -> (&'static str, Option<&'static str>) {
        match self {
            Self::Cpu => ("Max cpu time", Some("seconds")),
            Self::Fsize => ("Max file size", Some("bytes")),
            Self::Data => ("Max data size", Some("bytes")),
            Self::Stack => ("Max stack size", Some("bytes")),
            Self::Core => ("Max core file size", Some("bytes")),
            Self::Rss => ("Max resident set", Some("bytes")),
            Self::Nproc => ("Max processes", Some("processes")),
            Self::Nofile => ("Max open files", Some("files")),
            Self::Memlock => ("Max locked memory", Some("bytes")),
            Self::As => ("Max address space", Some("bytes")),
            Self::Locks => ("Max file locks", Some("locks")),
            Self::Sigpending => ("Max pending signals", Some("signals")),
            Self::Msgqueue => ("Max msgqueue size", Some("bytes")),
            Self::Nice => ("Max nice priority", None),
            Self::Rtprio => ("Max realtime priority", None),
            Self::Rttime => ("Max realtime timeout", Some("us")),
        }
    }
}

/// The kernel's largest `RLIMIT_NOFILE` hard limit (`fs.nr_open`'s default).
pub(crate) const NR_OPEN: u64 = 1 << 20;

/// A full limits table: every resource's soft and hard limit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rlimits(BTreeMap<Resource, Rlimit>);

impl Rlimits {
    /// Returns the kernel's defaults for a machine of `memory` bytes (`RLIMIT_NPROC` and
    /// `RLIMIT_SIGPENDING` scale with memory, as the kernel sets them at boot).
    #[must_use]
    pub fn kernel_defaults(memory: u64) -> Self {
        let threads = (memory / 4096 / 64).max(1);
        let mut t = BTreeMap::new();
        for r in Resource::ALL {
            let l = match r {
                Resource::Stack => Rlimit {
                    soft: Limit::Value(8 << 20),
                    hard: Limit::Infinity,
                },
                Resource::Core => Rlimit {
                    soft: Limit::Value(0),
                    hard: Limit::Infinity,
                },
                Resource::Nproc | Resource::Sigpending => Rlimit::values(threads, threads),
                Resource::Nofile => Rlimit::values(1024, 4096),
                Resource::Memlock => Rlimit::values(8 << 20, 8 << 20),
                Resource::Msgqueue => Rlimit::values(819_200, 819_200),
                Resource::Nice | Resource::Rtprio => Rlimit::values(0, 0),
                _ => Rlimit::both(Limit::Infinity),
            };
            t.insert(r, l);
        }
        Self(t)
    }

    /// Returns the limit of `resource`.
    #[must_use]
    pub fn get(&self, resource: Resource) -> Rlimit {
        self.0.get(&resource).copied().unwrap_or(Rlimit::both(Limit::Infinity))
    }

    /// Replaces the limit of `resource`, unchecked (a declaration, not a `setrlimit`).
    pub fn insert(&mut self, resource: Resource, limit: Rlimit) {
        self.0.insert(resource, limit);
    }

    /// Applies `setrlimit(resource, new)` as the kernel decides it for a caller with `caps`.
    ///
    /// # Errors
    ///
    /// [`Errno::EINVAL`] when the soft limit exceeds the hard one; [`Errno::EPERM`] when the hard
    /// limit rises without `CAP_SYS_RESOURCE`, or `RLIMIT_NOFILE` passes `fs.nr_open`.
    pub fn set(&mut self, resource: Resource, new: Rlimit, caps: CapSet) -> Result<(), Errno> {
        // `Limit`'s order puts every value below `Infinity`, as the kernel compares `RLIM_INFINITY`.
        if new.soft > new.hard {
            return Err(Errno::EINVAL);
        }
        if resource == Resource::Nofile && new.hard > Limit::Value(NR_OPEN) {
            return Err(Errno::EPERM);
        }
        let old = self.get(resource);
        if new.hard > old.hard && !caps.has(Cap::SYS_RESOURCE) {
            return Err(Errno::EPERM);
        }
        self.0.insert(resource, new);
        Ok(())
    }

    /// Returns `/proc/self/limits` for this table, in the kernel's exact layout.
    #[must_use]
    pub fn render(&self) -> String {
        let cell = |l: Limit| match l {
            Limit::Value(v) => format!("{v:<20} "),
            Limit::Infinity => format!("{:<20} ", "unlimited"),
        };
        let mut out = format!("{:<25} {:<20} {:<20} {:<10}\n", "Limit", "Soft Limit", "Hard Limit", "Units");
        for r in Resource::ALL {
            let (name, unit) = r.row();
            let l = self.get(r);
            out.push_str(&format!("{name:<25} {}{}", cell(l.soft), cell(l.hard)));
            match unit {
                Some(u) => out.push_str(&format!("{u:<10}\n")),
                None => out.push('\n'),
            }
        }
        out
    }
}

/// A scheduling policy for `sched_setscheduler`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SchedPolicy {
    /// `SCHED_OTHER`.
    Other,
    /// `SCHED_FIFO`.
    Fifo,
    /// `SCHED_RR`.
    Rr,
    /// `SCHED_BATCH`.
    Batch,
    /// `SCHED_IDLE`.
    Idle,
}

/// The caller's privilege and limits, as the kernel's checks read them.
#[derive(Debug, Clone, Copy)]
pub struct Credentials<'a> {
    /// The caller's effective capabilities.
    pub caps: CapSet,
    /// The caller's limits.
    pub limits: &'a Rlimits,
}

impl Credentials<'_> {
    /// Decides `mlock` of `add` more bytes on top of `already_locked`.
    ///
    /// # Errors
    ///
    /// [`Errno::EPERM`] when `RLIMIT_MEMLOCK` is 0 and the caller lacks `CAP_IPC_LOCK`;
    /// [`Errno::ENOMEM`] when the locked total would pass the limit.
    pub fn check_mlock(&self, already_locked: u64, add: u64) -> Result<(), Errno> {
        if self.caps.has(Cap::IPC_LOCK) {
            return Ok(());
        }
        let limit = self.limits.get(Resource::Memlock).soft;
        if limit == Limit::Value(0) {
            return Err(Errno::EPERM);
        }
        if limit.allows(already_locked.saturating_add(add)) { Ok(()) } else { Err(Errno::ENOMEM) }
    }

    /// Decides `sched_setscheduler(policy, prio)`.
    ///
    /// # Errors
    ///
    /// [`Errno::EINVAL`] for a priority outside the policy's range (1..=99 for FIFO and RR, 0
    /// otherwise); [`Errno::EPERM`] for a real-time policy without `CAP_SYS_NICE` past
    /// `RLIMIT_RTPRIO`.
    pub fn check_sched_setscheduler(&self, policy: SchedPolicy, prio: u32) -> Result<(), Errno> {
        let realtime = matches!(policy, SchedPolicy::Fifo | SchedPolicy::Rr);
        if realtime && !(1..=99).contains(&prio) || !realtime && prio != 0 {
            return Err(Errno::EINVAL);
        }
        if !realtime || self.caps.has(Cap::SYS_NICE) {
            return Ok(());
        }
        if self.limits.get(Resource::Rtprio).soft.allows(u64::from(prio)) {
            Ok(())
        } else {
            Err(Errno::EPERM)
        }
    }

    /// Decides `setpriority` from `current_nice` to `nice` (clamped to −20..=19, as the kernel does).
    ///
    /// # Errors
    ///
    /// [`Errno::EACCES`] when lowering the nice value past `RLIMIT_NICE` without `CAP_SYS_NICE`.
    pub fn check_setpriority(&self, current_nice: i32, nice: i32) -> Result<(), Errno> {
        let nice = nice.clamp(-20, 19);
        if nice >= current_nice || self.caps.has(Cap::SYS_NICE) {
            return Ok(());
        }
        // RLIMIT_NICE holds the ceiling as 20 − nice, so 0 allows no lowering at all.
        let wanted = u64::try_from(20 - nice).unwrap_or(0);
        let ceiling = self.limits.get(Resource::Nice).soft;
        if ceiling.allows(wanted) { Ok(()) } else { Err(Errno::EACCES) }
    }
}

impl fmt::Display for Limit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Value(v) => write!(f, "{v}"),
            Self::Infinity => f.write_str("unlimited"),
        }
    }
}
