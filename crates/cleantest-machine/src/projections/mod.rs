//! Projections: the bytes `/proc`, `/sys` and `/etc/machine-id` show, computed from the one
//! state on each read, and writes to them as the kernel's commands.

mod cgroup;
mod maps;
mod proc;
#[cfg(test)]
mod props;
mod sys;
#[cfg(test)]
mod tests;
mod write;

use std::collections::BTreeMap;

pub use self::maps::VmArea;
use crate::{
    block, devices,
    machine::Machine,
    numa::CpuList,
    pids::FIRST_MODEL_PID,
    rlimits::{CapSet, Rlimits},
};

/// `st_size` of every sysfs file.
pub(crate) const SYSFS_FILE_SIZE: u64 = 4096;

/// What a path under the model shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Projection {
    /// A file's text and its `st_size` (4096 under `/sys`, 0 under `/proc`, the length elsewhere).
    File {
        /// The text a read returns.
        text: String,
        /// `st_size`.
        size: u64,
    },
    /// A directory's entries, sorted.
    Dir(Vec<String>),
    /// A symbolic link's target, as `readlink` answers.
    Link(String),
}

impl Projection {
    /// Returns a file's text, or `None` for a directory or a link.
    #[must_use]
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::File { text, .. } => Some(text),
            Self::Dir(_) | Self::Link(_) => None,
        }
    }

    pub(crate) const fn sys(text: String) -> Self {
        Self::File { text, size: SYSFS_FILE_SIZE }
    }

    pub(crate) const fn proc(text: String) -> Self {
        Self::File { text, size: 0 }
    }

    pub(crate) fn dir<I: IntoIterator<Item = S>, S: Into<String>>(entries: I) -> Self {
        let mut v: Vec<String> = entries.into_iter().map(Into::into).collect();
        v.sort();
        v.dedup();
        Self::Dir(v)
    }
}

/// The calling process, as the per-process files (`/proc/self/*`) describe it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessView {
    /// The model PID.
    pub pid: u32,
    /// The parent's model PID.
    pub ppid: u32,
    /// `comm`, as `Name:` shows it.
    pub name: String,
    /// Bytes locked by `mlock` (`VmLck`).
    pub locked_bytes: u64,
    /// Bytes pinned by a device registration (`VmPin`).
    pub pinned_bytes: u64,
    /// Bytes of huge page mappings (`HugetlbPages`).
    pub hugetlb_bytes: u64,
    /// The first thread's affinity; `None` is the CPUs the SUT's cgroup allows.
    pub cpus_allowed: Option<CpuList>,
    /// The affinity of each of its other threads, by TID.
    pub threads_allowed: BTreeMap<u32, Option<CpuList>>,
    /// The TID of the thread that reads (`/proc/thread-self`); `None` is the first.
    pub thread: Option<u32>,
    /// The process's limits, when they differ from those the machine starts a process with.
    pub rlimits: Option<Rlimits>,
    /// Capabilities when the process's differ from the machine user's.
    pub caps: Option<CapSet>,
    /// The thread count.
    pub threads: u32,
    /// The mappings, by address (`maps`, `smaps`).
    pub mappings: Vec<VmArea>,
}

impl Default for ProcessView {
    fn default() -> Self {
        Self {
            pid: FIRST_MODEL_PID,
            ppid: 1,
            name: "cleantest".to_owned(),
            locked_bytes: 0,
            pinned_bytes: 0,
            hugetlb_bytes: 0,
            cpus_allowed: None,
            threads_allowed: BTreeMap::new(),
            thread: None,
            rlimits: None,
            caps: None,
            threads: 1,
            mappings: Vec::new(),
        }
    }
}

impl Machine {
    /// Returns what `path` shows to the process `view` describes, or `None` when the path does
    /// not exist on this machine (an undeclared page size, an absent node, an unknown file).
    #[must_use]
    pub fn project(&self, path: &str, view: &ProcessView) -> Option<Projection> {
        let path = normalize(path)?;
        if path == "/etc/machine-id" {
            let text = format!("{}\n", self.machine_id());
            let size = u64::try_from(text.len()).unwrap_or(0);
            return Some(Projection::File { text, size });
        }
        if path == "/proc" || path.starts_with("/proc/") {
            return proc::project(self, &path["/proc".len()..], view);
        }
        if let Some(rest) = under(&path, "/sys/fs/cgroup") {
            return cgroup::project(self, rest);
        }
        if let Some(rest) = under(&path, "/sys/bus/pci/devices") {
            return devices::project_pci(&self.spec.devices, rest);
        }
        if let Some(rest) = under(&path, "/sys/class/net") {
            return devices::project_net(&self.spec.devices, rest);
        }
        if let Some(rest) = under(&path, "/dev/dri") {
            return devices::project_dri(&self.spec.devices, rest);
        }
        if let Some(rest) = under(&path, "/sys/dev/char") {
            return devices::project_dev_char(&self.spec.devices, rest);
        }
        if let Some(rest) = under(&path, "/dev/udmabuf") {
            return devices::project_udmabuf(self.spec.udmabuf.as_ref(), false, rest);
        }
        if let Some(rest) = under(&path, "/sys/module/udmabuf") {
            return devices::project_udmabuf(self.spec.udmabuf.as_ref(), true, rest);
        }
        for (prefix, project) in [
            ("/sys/block", block::project_block as fn(&block::Blocks, &str) -> Option<Projection>),
            ("/sys/class/block", block::project_class_block),
            ("/sys/dev/block", block::project_dev_block),
            ("/sys/class/nvme", block::project_nvme),
            ("/sys/module/nvme", block::project_module_nvme),
        ] {
            if !self.blocks.is_empty()
                && let Some(rest) = under(&path, prefix)
            {
                return project(&self.blocks, rest);
            }
        }
        if path == "/sys" || path.starts_with("/sys/") {
            return sys::project(self, &path["/sys".len()..]);
        }
        None
    }
}

/// Returns `path` with repeated and trailing slashes removed, or `None` unless it is absolute.
pub(crate) fn normalize(path: &str) -> Option<String> {
    if !path.starts_with('/') {
        return None;
    }
    let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty() && *p != ".").collect();
    if parts.contains(&"..") {
        return None;
    }
    Some(format!("/{}", parts.join("/")))
}

/// Returns the rest of `path` after `prefix` (`""` or `/…`), when `path` is `prefix` or below it.
pub(crate) fn under<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = path.strip_prefix(prefix)?;
    (rest.is_empty() || rest.starts_with('/')).then_some(rest)
}

/// Returns a meminfo line: the label padded to 16 columns, the value right-aligned in 8, ` kB`.
pub(crate) fn kb_line(label: &str, kb: u64) -> String {
    format!("{:<16}{kb:>8} kB\n", format!("{label}:"))
}
