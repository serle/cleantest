//! `/sys`: NUMA nodes, CPUs, huge page pools, THP and KSM.

use super::{
    Projection,
    proc::{MemFigures, hugetlb_bytes},
};
use crate::{
    block::project_module_nvme,
    machine::Machine,
    numa::CpuList,
    spec::PageSize,
    thp::{ThpFile, ThpMode},
};

/// The files of a global pool directory.
pub(super) const POOL_FILES: [&str; 6] = [
    "free_hugepages",
    "nr_hugepages",
    "nr_hugepages_mempolicy",
    "nr_overcommit_hugepages",
    "resv_hugepages",
    "surplus_hugepages",
];
/// The files of a node's pool directory.
pub(super) const NODE_POOL_FILES: [&str; 3] = ["free_hugepages", "nr_hugepages", "surplus_hugepages"];

/// Projects `rest`, the path below `/sys` (`""` or `/…`).
pub(super) fn project(m: &Machine, rest: &str) -> Option<Projection> {
    let line = |t: String| Some(Projection::sys(format!("{t}\n")));
    match rest {
        // The block devices' directories exist on a machine that declares one.
        "" if !m.blocks().is_empty() => Some(Projection::dir(["block", "bus", "class", "dev", "devices", "fs", "kernel", "module"])),
        "" => Some(Projection::dir(["bus", "class", "devices", "fs", "kernel"])),
        "/dev" if !m.blocks().is_empty() => Some(Projection::dir(["block"])),
        "/class" if !m.blocks().is_empty() => Some(Projection::dir(["block", "net", "nvme"])),
        "/module" if !m.blocks().is_empty() => Some(Projection::dir(project_module_nvme(m.blocks(), "").map(|_| "nvme"))),
        "/kernel" => Some(Projection::dir(["mm"])),
        "/kernel/mm" => Some(Projection::dir(["hugepages", "ksm", "transparent_hugepage"])),
        "/kernel/mm/hugepages" => Some(Projection::dir(m.pools().sizes().map(PageSize::sysfs_dir))),
        "/kernel/mm/transparent_hugepage" => Some(Projection::dir(["defrag", "enabled", "hpage_pmd_size", "shmem_enabled"])),
        "/kernel/mm/transparent_hugepage/enabled" => Some(thp_file(ThpFile::Enabled, m.thp().enabled)),
        "/kernel/mm/transparent_hugepage/defrag" => Some(thp_file(ThpFile::Defrag, m.thp().defrag)),
        "/kernel/mm/transparent_hugepage/shmem_enabled" => Some(thp_file(ThpFile::ShmemEnabled, m.thp().shmem_enabled)),
        "/kernel/mm/transparent_hugepage/hpage_pmd_size" => line(PageSize::MIB2.bytes().to_string()),
        "/kernel/mm/ksm" => Some(Projection::dir(KSM_FILES.map(|(k, _)| k))),
        "/devices" => Some(Projection::dir(["system"])),
        "/devices/system" => Some(Projection::dir(["cpu", "node"])),
        "/devices/system/cpu" => Some(Projection::dir(["isolated", "online", "possible", "present"])),
        "/devices/system/cpu/online" => line(m.online_cpus().to_string()),
        "/devices/system/cpu/possible" | "/devices/system/cpu/present" => line(m.possible_cpus().to_string()),
        "/devices/system/cpu/isolated" => line(m.spec().cpus.isolated.to_string()),
        "/devices/system/node" => Some(Projection::dir(
            m.nodes()
                .iter()
                .map(|n| format!("node{n}"))
                .chain(["has_cpu", "has_memory", "has_normal_memory", "online", "possible"].map(String::from)),
        )),
        "/devices/system/node/online" | "/devices/system/node/possible" => line(node_list(m, |_| true).to_string()),
        "/devices/system/node/has_memory" | "/devices/system/node/has_normal_memory" => line(node_list(m, |n| m.spec().numa.get(n).is_some_and(|s| s.memory > 0)).to_string()),
        "/devices/system/node/has_cpu" => line(node_list(m, |n| m.spec().numa.get(n).is_some_and(|s| !s.cpus.is_empty())).to_string()),
        _ => {
            if let Some(file) = rest.strip_prefix("/kernel/mm/ksm/") {
                return ksm_file(m, file);
            }
            if let Some(tail) = rest.strip_prefix("/kernel/mm/hugepages/") {
                return pool_file(m, tail, None);
            }
            node_file(m, rest.strip_prefix("/devices/system/node/node")?)
        }
    }
}

const KSM_FILES: [(&str, &str); 8] = [
    ("full_scans", "0"),
    ("max_page_sharing", "256"),
    ("merge_across_nodes", "1"),
    ("pages_shared", ""),
    ("pages_sharing", ""),
    ("pages_to_scan", "100"),
    ("run", ""),
    ("sleep_millisecs", "20"),
];

fn ksm_file(m: &Machine, file: &str) -> Option<Projection> {
    let (_, default) = KSM_FILES.iter().find(|(k, _)| *k == file)?;
    let value = match file {
        "run" => m.ksm_run().to_string(),
        "pages_shared" => m.events().ksm_pages_shared.to_string(),
        "pages_sharing" => m.events().ksm_pages_sharing.to_string(),
        _ => m.knob(&format!("ksm/{file}")).unwrap_or(default).to_owned(),
    };
    Some(Projection::sys(format!("{value}\n")))
}

fn thp_file(file: ThpFile, mode: ThpMode) -> Projection {
    Projection::sys(file.render(mode))
}

fn node_list(m: &Machine, keep: impl Fn(usize) -> bool) -> CpuList {
    m.nodes().into_iter().filter(|&n| usize::try_from(n).is_ok_and(&keep)).collect()
}

/// Parses `hugepages-<kb>kB` into a size the machine offers.
pub(super) fn offered_size(m: &Machine, dir: &str) -> Option<PageSize> {
    let kb = dir.strip_prefix("hugepages-")?.strip_suffix("kB")?.parse().ok()?;
    PageSize::from_kb(kb).filter(|&s| m.pools().offers(s))
}

/// Projects `hugepages-<kb>kB[/<file>]` of the global pools (`node` `None`) or of one node.
fn pool_file(m: &Machine, tail: &str, node: Option<u32>) -> Option<Projection> {
    let (dir, file) = tail.split_once('/').unwrap_or((tail, ""));
    let size = offered_size(m, dir)?;
    let files: &[&str] = if node.is_some() { &NODE_POOL_FILES } else { &POOL_FILES };
    if file.is_empty() {
        return Some(Projection::dir(files.iter().copied()));
    }
    if !files.contains(&file) {
        return None;
    }
    let p = m.pool(size, node)?;
    let value = match file {
        "free_hugepages" => p.free,
        "nr_hugepages" | "nr_hugepages_mempolicy" => p.nr,
        "nr_overcommit_hugepages" => m.pools().overcommit(size).unwrap_or(0),
        "resv_hugepages" => p.rsvd,
        _ => p.surplus,
    };
    Some(Projection::sys(format!("{value}\n")))
}

fn node_file(m: &Machine, rest: &str) -> Option<Projection> {
    let (num, tail) = rest.split_once('/').unwrap_or((rest, ""));
    if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let n: u32 = num.parse().ok()?;
    let spec = m.spec().numa.get(usize::try_from(n).ok()?)?;
    let line = |t: String| Some(Projection::sys(format!("{t}\n")));
    match tail {
        "" => Some(Projection::dir(["cpulist", "cpumap", "distance", "hugepages", "meminfo"])),
        "cpulist" => line(spec.cpus.to_string()),
        "cpumap" => line(spec.cpus.to_mask(m.possible_cpus().last().map_or(1, |c| c + 1))),
        "distance" => {
            let count = m.nodes().len();
            let d: Vec<String> = if spec.distances.is_empty() {
                m.nodes().iter().map(|&j| if j == n { "10" } else { "20" }.to_owned()).collect()
            } else {
                spec.distances.iter().map(ToString::to_string).collect()
            };
            debug_assert_eq!(d.len(), count, "invariant: validation gives one distance per node");
            line(d.join(" "))
        }
        "meminfo" => Some(Projection::sys(node_meminfo(m, n, spec.memory))),
        "hugepages" => Some(Projection::dir(m.pools().sizes().map(PageSize::sysfs_dir))),
        _ => pool_file(m, tail.strip_prefix("hugepages/")?, Some(n)),
    }
}

fn node_meminfo(m: &Machine, n: u32, memory: u64) -> String {
    let counted = if m.pools().is_accounted() { hugetlb_bytes(m, Some(n)) } else { 0 };
    let f = MemFigures::new(memory, counted);
    let t = f.total;
    let (slab, srecl) = (t / 64, t / 128);
    let rows: [(&str, u64); 36] = [
        ("MemTotal", t),
        ("MemFree", f.free),
        ("MemUsed", t - f.free),
        ("SwapCached", 0),
        ("Active", f.anon_active + f.file_active),
        ("Inactive", f.anon_inactive + f.file_inactive),
        ("Active(anon)", f.anon_active),
        ("Inactive(anon)", f.anon_inactive),
        ("Active(file)", f.file_active),
        ("Inactive(file)", f.file_inactive),
        ("Unevictable", 0),
        ("Mlocked", 0),
        ("Dirty", 0),
        ("Writeback", 0),
        ("FilePages", f.file_active + f.file_inactive),
        ("Mapped", t / 512),
        ("AnonPages", f.anon_active + f.anon_inactive),
        ("Shmem", t / 1024),
        ("KernelStack", 16_384),
        ("PageTables", t / 1024),
        ("SecPageTables", 0),
        ("NFS_Unstable", 0),
        ("Bounce", 0),
        ("WritebackTmp", 0),
        ("KReclaimable", srecl),
        ("Slab", slab),
        ("SReclaimable", srecl),
        ("SUnreclaim", slab - srecl),
        ("AnonHugePages", 0),
        ("ShmemHugePages", 0),
        ("ShmemPmdMapped", 0),
        ("FileHugePages", 0),
        ("FilePmdMapped", 0),
        ("Unaccepted", 0),
        ("GPUActive", 0),
        ("GPUReclaim", 0),
    ];
    let mut s: String = rows.iter().map(|(k, v)| format!("Node {n} {:<16}{v:>8} kB\n", format!("{k}:"))).collect();
    let p = m.pool(m.pools().default_size(), Some(n));
    let (nr, free, surp) = p.map_or((0, 0, 0), |p| (p.nr, p.free, p.surplus));
    s.push_str(&format!(
        "Node {n} HugePages_Total: {nr:>5}\nNode {n} HugePages_Free:  {free:>5}\nNode {n} HugePages_Surp:  {surp:>5}\n"
    ));
    s
}
