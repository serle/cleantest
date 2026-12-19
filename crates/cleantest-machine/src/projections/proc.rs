//! `/proc`: meminfo, the kernel's identity files, `/proc/sys`, and the per-process files.

use super::{ProcessView, Projection, kb_line, maps};
use crate::{machine::Machine, numa::CpuList, rlimits::CapSet, spec::PageSize};

const FILESYSTEMS: &str = "nodev\tsysfs\nnodev\ttmpfs\nnodev\tbdev\nnodev\tproc\nnodev\tcgroup\nnodev\tcgroup2\nnodev\tcpuset\nnodev\tdevtmpfs\nnodev\tconfigfs\nnodev\tdebugfs\nnodev\ttracefs\nnodev\tsecurityfs\nnodev\tsockfs\nnodev\tbpf\nnodev\tpipefs\nnodev\tramfs\nnodev\thugetlbfs\nnodev\tdevpts\n\text3\n\text2\n\text4\n\tsquashfs\n\tvfat\nnodev\tmqueue\nnodev\tresctrl\nnodev\tpstore\n\tbtrfs\nnodev\tautofs\n";

const BASE_MOUNTS: &str = "sysfs /sys sysfs rw,nosuid,nodev,noexec,relatime 0 0\nproc /proc proc rw,nosuid,nodev,noexec,relatime 0 0\ncgroup2 /sys/fs/cgroup cgroup2 rw,nosuid,nodev,noexec,relatime,nsdelegate,memory_recursiveprot 0 0\n";

/// Projects `rest`, the path below `/proc` (`""` or `/…`).
pub(super) fn project(m: &Machine, rest: &str, view: &ProcessView) -> Option<Projection> {
    let text = |t: String| Some(Projection::proc(t));
    match rest {
        "" => Some(Projection::dir(
            ["cmdline", "filesystems", "meminfo", "mounts", "self", "sys", "thread-self"]
                .into_iter()
                .map(String::from)
                .chain(m.pids().live_pids().into_iter().chain([view.pid]).map(|p| p.to_string())),
        )),
        "/self" => Some(Projection::Link(view.pid.to_string())),
        "/thread-self" => Some(Projection::Link(format!("{}/task/{}", view.pid, view.thread.unwrap_or(view.pid)))),
        "/mounts" => Some(Projection::Link("self/mounts".to_owned())),
        "/meminfo" => text(meminfo(m)),
        "/cmdline" => text(format!("{}\n", m.spec().kernel.cmdline)),
        "/filesystems" => text(FILESYSTEMS.to_owned()),
        "/version_signature" => m.spec().kernel.version_signature.as_ref().map(|s| Projection::proc(format!("{s}\n"))),
        _ => {
            if let Some(sys) = rest.strip_prefix("/sys") {
                return project_sysctl(m, sys);
            }
            let rest = rest.strip_prefix('/')?;
            let (pid, tail) = rest.split_once('/').unwrap_or((rest, ""));
            // A path through `self` or `thread-self` resolves as the kernel's links do.
            let own = view.pid.to_string();
            let thread = format!("task/{}/{tail}", view.thread.unwrap_or(view.pid));
            let (pid, tail) = match pid {
                "self" => (own.as_str(), tail),
                "thread-self" => (own.as_str(), thread.trim_end_matches('/')),
                _ => (pid, tail),
            };
            let pid: u32 = pid.parse().ok()?;
            if pid != view.pid {
                return None;
            }
            let tail = match tail.strip_prefix("task/") {
                Some(t) => {
                    let (tid, inner) = t.split_once('/').unwrap_or((t, ""));
                    let tid: u32 = tid.parse().ok()?;
                    let allowed = if tid == view.pid { &view.cpus_allowed } else { view.threads_allowed.get(&tid)? };
                    return match inner {
                        "" => Some(Projection::dir(["status"])),
                        "status" => Some(Projection::proc(status(m, view, tid, allowed.as_ref()))),
                        _ => process_file(m, inner, view),
                    };
                }
                None => tail,
            };
            process_file(m, tail, view)
        }
    }
}

fn process_file(m: &Machine, file: &str, view: &ProcessView) -> Option<Projection> {
    let text = match file {
        "" => return Some(Projection::dir(["cgroup", "limits", "maps", "mountinfo", "mounts", "smaps", "status", "task"])),
        "task" => return Some(Projection::dir([view.pid.to_string()])),
        "limits" => view.rlimits.as_ref().unwrap_or(m.rlimits()).render(),
        "status" => status(m, view, view.pid, view.cpus_allowed.as_ref()),
        "maps" => maps::maps(&view.mappings),
        "smaps" => maps::smaps(&view.mappings),
        "cgroup" => format!("0::{}\n", m.cgroups().self_path()),
        "mounts" => format!("{BASE_MOUNTS}{}", m.mounts().mounts_lines()),
        "mountinfo" => m.mounts().mountinfo_lines(),
        _ => return None,
    };
    Some(Projection::proc(text))
}

fn project_sysctl(m: &Machine, rest: &str) -> Option<Projection> {
    let text = |t: String| Some(Projection::proc(format!("{t}\n")));
    let default = m.pools().default_size();
    match rest {
        "" => Some(Projection::dir(["kernel", "vm"])),
        "/kernel" => Some(Projection::dir(["io_uring_disabled", "numa_balancing", "osrelease", "ostype", "random"])),
        "/kernel/random" => Some(Projection::dir(["boot_id"])),
        "/kernel/osrelease" => text(m.release().to_string()),
        "/kernel/ostype" => text("Linux".to_owned()),
        "/kernel/io_uring_disabled" => text(m.io_uring_disabled.to_string()),
        "/kernel/numa_balancing" => text(m.knob("numa_balancing").unwrap_or("0").to_owned()),
        "/kernel/random/boot_id" => text(m.boot_id()),
        "/vm" => Some(Projection::dir(vm_entries(m))),
        "/vm/nr_hugepages" | "/vm/nr_hugepages_mempolicy" => text(m.pool(default, None).map_or(0, |p| p.nr).to_string()),
        "/vm/nr_overcommit_hugepages" => text(m.pools().overcommit(default).unwrap_or(0).to_string()),
        _ => {
            let knob = rest.strip_prefix("/vm/")?;
            if !is_vm_knob(knob) {
                return None;
            }
            m.knob(knob).map(|v| Projection::proc(format!("{v}\n")))
        }
    }
}

/// Returns `true` for a key of the machine's knob table that `/proc/sys/vm` shows.
pub(super) fn is_vm_knob(name: &str) -> bool {
    name != "numa_balancing" && !name.contains('/') && !name.contains('.')
}

fn vm_entries(m: &Machine) -> Vec<String> {
    let mut v: Vec<String> = m.knobs.keys().filter(|k| is_vm_knob(k)).cloned().collect();
    v.extend(["nr_hugepages", "nr_hugepages_mempolicy", "nr_overcommit_hugepages"].map(String::from));
    v
}

/// The status of thread `tid`, whose affinity is `allowed`.
fn status(m: &Machine, view: &ProcessView, tid: u32, allowed: Option<&CpuList>) -> String {
    let caps = view.caps.unwrap_or_else(|| m.caps());
    let uid = m.uid();
    let allowed = allowed.cloned().unwrap_or_else(|| m.allowed_cpus());
    let nbits = m.possible_cpus().last().map_or(1, |c| c + 1);
    let nodes = m.nodes().len();
    let pid = view.pid;
    let mut s = String::new();
    let mut line = |k: &str, v: String| s.push_str(&format!("{k}:\t{v}\n"));
    line("Name", view.name.chars().take(15).collect());
    line("Umask", "0022".to_owned());
    line("State", "R (running)".to_owned());
    line("Tgid", pid.to_string());
    line("Ngid", "0".to_owned());
    line("Pid", tid.to_string());
    line("PPid", view.ppid.to_string());
    line("TracerPid", "0".to_owned());
    line("Uid", format!("{uid}\t{uid}\t{uid}\t{uid}"));
    line("Gid", format!("{uid}\t{uid}\t{uid}\t{uid}"));
    line("NStgid", pid.to_string());
    line("NSpid", tid.to_string());
    line("Kthread", "0".to_owned());
    line("VmLck", format!("{:>8} kB", view.locked_bytes >> 10));
    line("VmPin", format!("{:>8} kB", view.pinned_bytes >> 10));
    line("HugetlbPages", format!("{:>8} kB", view.hugetlb_bytes >> 10));
    line("Threads", view.threads.to_string());
    line("CapInh", CapSet::EMPTY.to_hex());
    line("CapPrm", caps.to_hex());
    line("CapEff", caps.to_hex());
    line("CapBnd", CapSet::ALL.to_hex());
    line("CapAmb", CapSet::EMPTY.to_hex());
    line("NoNewPrivs", "0".to_owned());
    line("Cpus_allowed", allowed.to_mask(nbits));
    line("Cpus_allowed_list", allowed.to_string());
    line("Mems_allowed_list", if nodes > 1 { format!("0-{}", nodes - 1) } else { "0".to_owned() });
    s
}

/// The memory figures a meminfo file shows, in KiB, for a machine or one node.
pub(super) struct MemFigures {
    pub(super) total: u64,
    pub(super) free: u64,
    pub(super) anon_active: u64,
    pub(super) anon_inactive: u64,
    pub(super) file_active: u64,
    pub(super) file_inactive: u64,
}

impl MemFigures {
    /// Returns plausible figures for `total_bytes` of memory of which `hugetlb_bytes` are in
    /// huge page pools: a sixteenth in use besides the pools, the rest free.
    pub(super) fn new(total_bytes: u64, hugetlb_bytes: u64) -> Self {
        let total = total_bytes >> 10;
        let used = total / 16;
        Self {
            total,
            free: total.saturating_sub(hugetlb_bytes >> 10).saturating_sub(used),
            anon_active: total / 128,
            anon_inactive: total / 512,
            file_active: total / 256,
            file_inactive: total / 64,
        }
    }
}

/// Returns the bytes in the accounted pools of every size (on `node`, or all nodes).
pub(super) fn hugetlb_bytes(m: &Machine, node: Option<u32>) -> u64 {
    m.pools()
        .sizes()
        .filter_map(|s| m.pool(s, node).map(|p| p.nr.saturating_mul(s.bytes())))
        .fold(0u64, u64::saturating_add)
}

fn meminfo(m: &Machine) -> String {
    let total_bytes = m.spec().numa.iter().map(|n| n.memory).fold(0u64, u64::saturating_add);
    let counted = if m.pools().is_accounted() { hugetlb_bytes(m, None) } else { 0 };
    let f = MemFigures::new(total_bytes, counted);
    let t = f.total;
    let (slab, srecl) = (t / 64, t / 128);
    let d1g = (t / 2) / (1 << 20) * (1 << 20);
    let d2m = (t - d1g - t / 64) / 2048 * 2048;
    let d4k = t - d1g - d2m;
    let rows: [(&str, u64); 39] = [
        ("MemTotal", t),
        ("MemFree", f.free),
        ("MemAvailable", f.free + t / 32),
        ("Buffers", t / 128),
        ("Cached", f.file_active + f.file_inactive),
        ("SwapCached", 0),
        ("Active", f.anon_active + f.file_active),
        ("Inactive", f.anon_inactive + f.file_inactive),
        ("Active(anon)", f.anon_active),
        ("Inactive(anon)", f.anon_inactive),
        ("Active(file)", f.file_active),
        ("Inactive(file)", f.file_inactive),
        ("Unevictable", 0),
        ("Mlocked", 0),
        ("SwapTotal", 0),
        ("SwapFree", 0),
        ("Zswap", 0),
        ("Zswapped", 0),
        ("Dirty", 0),
        ("Writeback", 0),
        ("AnonPages", f.anon_active + f.anon_inactive),
        ("Mapped", t / 512),
        ("Shmem", t / 1024),
        ("KReclaimable", srecl),
        ("Slab", slab),
        ("SReclaimable", srecl),
        ("SUnreclaim", slab - srecl),
        ("KernelStack", 16_384),
        ("PageTables", t / 1024),
        ("SecPageTables", 0),
        ("NFS_Unstable", 0),
        ("Bounce", 0),
        ("WritebackTmp", 0),
        ("CommitLimit", t.saturating_sub(counted >> 10) / 2),
        ("Committed_AS", t / 8),
        ("VmallocTotal", 34_359_738_367),
        ("VmallocUsed", 65_536),
        ("VmallocChunk", 0),
        ("Percpu", u64::try_from(m.possible_cpus().len()).unwrap_or(0) * 1024),
    ];
    let mut s: String = rows.iter().map(|(k, v)| kb_line(k, *v)).collect();
    s.push_str("HardwareCorrupted:     0 kB\n");
    for k in [
        "AnonHugePages",
        "ShmemHugePages",
        "ShmemPmdMapped",
        "FileHugePages",
        "FilePmdMapped",
        "CmaTotal",
        "CmaFree",
        "Unaccepted",
        "Balloon",
        "GPUActive",
        "GPUReclaim",
    ] {
        s.push_str(&kb_line(k, 0));
    }
    s.push_str(&hugepages_lines(m));
    s.push_str(&kb_line("DirectMap4k", d4k));
    s.push_str(&kb_line("DirectMap2M", d2m));
    s.push_str(&kb_line("DirectMap1G", d1g));
    s
}

/// Returns meminfo's `HugePages_*`, `Hugepagesize` and `Hugetlb` lines.
pub(super) fn hugepages_lines(m: &Machine) -> String {
    let size: PageSize = m.pools().default_size();
    let p = m.pool(size, None);
    let (nr, free, rsvd, surp) = p.map_or((0, 0, 0, 0), |p| (p.nr, p.free, p.rsvd, p.surplus));
    format!(
        "HugePages_Total:   {nr:>5}\nHugePages_Free:    {free:>5}\nHugePages_Rsvd:    {rsvd:>5}\nHugePages_Surp:    {surp:>5}\n{}{}",
        kb_line("Hugepagesize", size.kb()),
        kb_line("Hugetlb", hugetlb_bytes(m, None) >> 10)
    )
}
