//! Writes to projected files: each `write` one command, as the kernel takes it.

use std::str;

use super::{ProcessView, Projection, normalize, proc::is_vm_knob, sys::offered_size, under};
use crate::{
    cgroups::MemoryFile,
    errno::Errno,
    machine::Machine,
    rlimits::Limit,
    spec::PageSize,
    thp::{ThpFile, ThpMode},
};

/// What a writable file controls.
enum Target {
    NrHugepages(PageSize, Option<u32>),
    Overcommit(PageSize),
    VmKnob(String),
    IoUringDisabled,
    NumaBalancing,
    Thp(ThpFile),
    KsmRun,
    KsmKnob(String),
    CgroupMemory(MemoryFile),
}

impl Machine {
    /// Writes `bytes` to `path` as one command and returns the bytes taken. A `nr_hugepages`
    /// write succeeds even when the pool reaches only part of the request.
    ///
    /// # Errors
    ///
    /// [`Errno::ENOENT`] for a path the machine lacks; [`Errno::EISDIR`] for a directory;
    /// [`Errno::EACCES`] for a read-only file, or a `/proc/sys` or `/sys` write by a user who
    /// is not root; [`Errno::EINVAL`] for a value the file does not take.
    pub fn write(&mut self, path: &str, bytes: &[u8], view: &ProcessView) -> Result<usize, Errno> {
        let path = normalize(path).ok_or(Errno::ENOENT)?;
        match self.project(&path, view).ok_or(Errno::ENOENT)? {
            Projection::Dir(_) => return Err(Errno::EISDIR),
            Projection::Link(_) => return Err(Errno::EINVAL),
            Projection::File { .. } => {}
        }
        let target = self.target(&path).ok_or(Errno::EACCES)?;
        let cgroup = matches!(target, Target::CgroupMemory(_));
        if !cgroup && !self.is_root() {
            return Err(Errno::EACCES);
        }
        let value = command(bytes).ok_or(Errno::EINVAL)?;
        self.apply(target, value)?;
        Ok(bytes.len())
    }

    fn target(&self, path: &str) -> Option<Target> {
        let default = self.pools.default_size();
        if let Some(rest) = under(path, "/proc/sys/vm") {
            let name = rest.strip_prefix('/')?;
            return Some(match name {
                "nr_hugepages" | "nr_hugepages_mempolicy" => Target::NrHugepages(default, None),
                "nr_overcommit_hugepages" => Target::Overcommit(default),
                knob if is_vm_knob(knob) => Target::VmKnob(knob.to_owned()),
                _ => return None,
            });
        }
        match path {
            "/proc/sys/kernel/io_uring_disabled" => return Some(Target::IoUringDisabled),
            "/proc/sys/kernel/numa_balancing" => return Some(Target::NumaBalancing),
            "/sys/kernel/mm/transparent_hugepage/enabled" => return Some(Target::Thp(ThpFile::Enabled)),
            "/sys/kernel/mm/transparent_hugepage/defrag" => return Some(Target::Thp(ThpFile::Defrag)),
            "/sys/kernel/mm/transparent_hugepage/shmem_enabled" => return Some(Target::Thp(ThpFile::ShmemEnabled)),
            "/sys/kernel/mm/ksm/run" => return Some(Target::KsmRun),
            _ => {}
        }
        if let Some(file) = path.strip_prefix("/sys/kernel/mm/ksm/") {
            return matches!(file, "pages_to_scan" | "sleep_millisecs" | "merge_across_nodes" | "max_page_sharing").then(|| Target::KsmKnob(file.to_owned()));
        }
        if let Some(rest) = path.strip_prefix("/sys/kernel/mm/hugepages/") {
            let (dir, file) = rest.split_once('/')?;
            let size = offered_size(self, dir)?;
            return match file {
                "nr_hugepages" | "nr_hugepages_mempolicy" => Some(Target::NrHugepages(size, None)),
                "nr_overcommit_hugepages" => Some(Target::Overcommit(size)),
                _ => None,
            };
        }
        if let Some(rest) = path.strip_prefix("/sys/devices/system/node/node") {
            let (num, tail) = rest.split_once('/')?;
            let node: u32 = num.parse().ok()?;
            let (dir, file) = tail.strip_prefix("hugepages/")?.split_once('/')?;
            return (file == "nr_hugepages").then_some(Target::NrHugepages(offered_size(self, dir)?, Some(node)));
        }
        if let Some(rest) = under(path, "/sys/fs/cgroup") {
            let own = self.cgroups.dirs().last().map(|d| d.visible.clone()).unwrap_or_default();
            let (dir, file) = rest.rsplit_once('/')?;
            if dir != own || self.cgroups.dirs().last().is_none_or(|d| d.limits.is_none()) {
                return None;
            }
            return match file {
                "memory.max" => Some(Target::CgroupMemory(MemoryFile::Max)),
                "memory.high" => Some(Target::CgroupMemory(MemoryFile::High)),
                _ => None,
            };
        }
        None
    }

    fn apply(&mut self, target: Target, value: &str) -> Result<(), Errno> {
        let number = || value.parse::<u64>().map_err(|_| Errno::EINVAL);
        let small = |max: u8| value.parse::<u8>().ok().filter(|v| *v <= max).ok_or(Errno::EINVAL);
        match target {
            Target::NrHugepages(size, node) => {
                self.pools.set_nr(size, node, number()?);
            }
            Target::Overcommit(size) => {
                self.pools.set_overcommit(size, number()?);
            }
            Target::VmKnob(name) => {
                if value.split_whitespace().any(|t| t.parse::<i64>().is_err()) {
                    return Err(Errno::EINVAL);
                }
                self.knobs.insert(name, value.to_owned());
            }
            Target::IoUringDisabled => self.io_uring_disabled = small(2)?,
            Target::NumaBalancing => {
                self.knobs.insert("numa_balancing".to_owned(), small(3)?.to_string());
            }
            Target::Thp(file) => {
                let mode: ThpMode = value.parse().map_err(|_| Errno::EINVAL)?;
                if !file.offers(mode) {
                    return Err(Errno::EINVAL);
                }
                match file {
                    ThpFile::Enabled => self.thp.enabled = mode,
                    ThpFile::Defrag => self.thp.defrag = mode,
                    ThpFile::ShmemEnabled => self.thp.shmem_enabled = mode,
                }
            }
            Target::KsmRun => self.ksm_run = small(2)?,
            Target::KsmKnob(name) => {
                self.knobs.insert(format!("ksm/{name}"), number()?.to_string());
            }
            Target::CgroupMemory(file) => {
                // The kernel keeps a memory limit in whole pages.
                let limit = if value == "max" { Limit::Infinity } else { Limit::Value(number()? / 4096 * 4096) };
                self.cgroups.set_memory(file, limit);
            }
        }
        Ok(())
    }
}

/// Returns the command a write carries: UTF-8, one trailing newline allowed, not empty, no
/// other whitespace at the ends.
fn command(bytes: &[u8]) -> Option<&str> {
    let text = str::from_utf8(bytes).ok()?;
    let text = text.strip_suffix('\n').unwrap_or(text);
    (!text.is_empty() && text.trim() == text).then_some(text)
}
