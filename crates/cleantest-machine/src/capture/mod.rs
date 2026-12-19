//! Capture: a declaration built from a real host's file texts, which the caller read. Projecting
//! the captured machine reproduces the host's huge page, THP, CPU and node values.

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use crate::{
    numa::CpuList,
    rlimits::{CapSet, Limit, Rlimit},
    spec::{MachineSpec, NodeSpec, PageSize, PoolSpec},
    thp::{ThpFile, selected_mode},
};

/// Builds a declaration from a host's files, keyed by absolute path.
///
/// The keys are paths such as `/proc/meminfo` and `/sys/devices/system/node/node0/cpulist`; a
/// file absent or unparseable leaves the default. A pool's free pages become `used = nr − free`, so the captured machine's
/// `free_hugepages` reads as the host's did; the identities (`boot_id`, machine id) are not
/// taken.
#[must_use]
pub fn spec_from_host(files: &BTreeMap<String, String>) -> MachineSpec {
    let get = |p: &str| files.get(p).map(String::as_str);
    let mut spec = MachineSpec::default();
    if let Some(r) = get("/proc/sys/kernel/osrelease") {
        r.trim().clone_into(&mut spec.kernel.release);
    }
    spec.kernel.version_signature = get("/proc/version_signature").map(|s| s.trim_end_matches('\n').to_owned());
    if let Some(c) = get("/proc/cmdline") {
        c.trim_end_matches('\n').clone_into(&mut spec.kernel.cmdline);
    }
    if let Some(v) = get("/proc/sys/kernel/io_uring_disabled").and_then(|t| t.trim().parse().ok()) {
        spec.kernel.io_uring_disabled = v;
    }
    capture_numa(files, &mut spec);
    if let Some(l) = get("/sys/devices/system/cpu/isolated").and_then(|t| t.trim_end().parse().ok()) {
        spec.cpus.isolated = l;
    }
    spec.cpus.online = get("/sys/devices/system/cpu/online").and_then(|t| t.trim_end().parse().ok());
    for (file, slot) in [
        (ThpFile::Enabled, &mut spec.thp.enabled),
        (ThpFile::Defrag, &mut spec.thp.defrag),
        (ThpFile::ShmemEnabled, &mut spec.thp.shmem_enabled),
    ] {
        if let Some(mode) = get(&format!("/sys/kernel/mm/transparent_hugepage/{}", file.name())).and_then(selected_mode) {
            *slot = mode;
        }
    }
    if let Some(run) = get("/sys/kernel/mm/ksm/run").and_then(|t| t.trim().parse().ok()) {
        spec.vm.ksm_run = run;
    }
    for (path, text) in files.range("/proc/sys/vm/".to_owned()..) {
        let Some(knob) = path.strip_prefix("/proc/sys/vm/") else { break };
        let value = text.trim();
        let integers = !value.is_empty() && value.split_whitespace().all(|t| t.parse::<i64>().is_ok());
        if integers && !knob.starts_with("nr_") && !knob.contains('/') {
            spec.vm.knobs.insert(knob.to_owned(), value.to_owned());
        }
    }
    if let Some(limits) = get("/proc/self/limits") {
        capture_limits(limits, &mut spec);
    }
    if let Some(status) = get("/proc/self/status") {
        capture_user(status, &mut spec);
    }
    spec.accounted = spec.numa.iter().any(|n| !n.hugepages.is_empty());
    spec
}

fn capture_numa(files: &BTreeMap<String, String>, spec: &mut MachineSpec) {
    let get = |p: &str| files.get(p).map(String::as_str);
    let Some(online) = get("/sys/devices/system/node/online").and_then(|t| t.trim_end().parse::<CpuList>().ok()) else {
        return;
    };
    let mut nodes = Vec::new();
    for n in 0..=online.last().unwrap_or(0) {
        let base = format!("/sys/devices/system/node/node{n}");
        let mut node = NodeSpec::default();
        if let Some(c) = get(&format!("{base}/cpulist")).and_then(|t| t.trim_end().parse().ok()) {
            node.cpus = c;
        }
        if let Some(d) = get(&format!("{base}/distance")).and_then(|t| t.split_whitespace().map(|w| w.parse().ok()).collect::<Option<Vec<u32>>>()) {
            node.distances = d;
        }
        if let Some(kb) = get(&format!("{base}/meminfo")).and_then(|t| meminfo_value(t, "MemTotal")) {
            node.memory = kb.saturating_mul(1024);
        }
        let prefix = format!("{base}/hugepages/hugepages-");
        for (path, text) in files.range(prefix.clone()..) {
            let Some(rest) = path.strip_prefix(&prefix) else { break };
            let Some(kb) = rest.strip_suffix("kB/nr_hugepages").and_then(|k| k.parse().ok()) else { continue };
            let (Some(size), Ok(nr)) = (PageSize::from_kb(kb), text.trim().parse::<u64>()) else { continue };
            let free = get(&format!("{prefix}{kb}kB/free_hugepages")).and_then(|t| t.trim().parse::<u64>().ok()).unwrap_or(nr);
            node.hugepages.insert(
                size,
                PoolSpec {
                    nr,
                    allocatable: None,
                    used: nr.saturating_sub(free),
                },
            );
        }
        nodes.push(node);
    }
    if nodes.len() == 1 && nodes[0].hugepages.is_empty() {
        // No per-node pool files: take the global ones for the single node.
        for (path, text) in files.range("/sys/kernel/mm/hugepages/hugepages-".to_owned()..) {
            let Some(rest) = path.strip_prefix("/sys/kernel/mm/hugepages/hugepages-") else { break };
            let Some(kb) = rest.strip_suffix("kB/nr_hugepages").and_then(|k| k.parse().ok()) else { continue };
            let (Some(size), Ok(nr)) = (PageSize::from_kb(kb), text.trim().parse::<u64>()) else { continue };
            let free = get(&format!("/sys/kernel/mm/hugepages/hugepages-{kb}kB/free_hugepages"))
                .and_then(|t| t.trim().parse::<u64>().ok())
                .unwrap_or(nr);
            nodes[0].hugepages.insert(
                size,
                PoolSpec {
                    nr,
                    allocatable: None,
                    used: nr.saturating_sub(free),
                },
            );
        }
    }
    if !nodes.is_empty() {
        spec.numa = nodes;
    }
}

/// Returns the KiB value of `key` in a meminfo text (`Node 0 MemTotal: 123 kB` too).
pub(crate) fn meminfo_value(text: &str, key: &str) -> Option<u64> {
    text.lines().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        (k.rsplit(' ').next() == Some(key)).then(|| v.split_whitespace().next()?.parse().ok())?
    })
}

fn capture_limits(text: &str, spec: &mut MachineSpec) {
    let value = |t: &str| if t == "unlimited" { Some(Limit::Infinity) } else { t.parse().ok().map(Limit::Value) };
    for line in text.lines().skip(1) {
        let name = line.get(..25).unwrap_or("").trim_end();
        let mut cells = line.get(26..).unwrap_or("").split_whitespace();
        let (Some(soft), Some(hard)) = (cells.next().and_then(value), cells.next().and_then(value)) else {
            continue;
        };
        let l = Rlimit { soft, hard };
        let r = &mut spec.rlimits;
        match name {
            "Max locked memory" => r.memlock = l,
            "Max realtime priority" => r.rtprio = l,
            "Max nice priority" => r.nice = l,
            "Max stack size" => r.stack = l,
            "Max open files" => r.nofile = l,
            _ => {}
        }
    }
}

fn capture_user(status: &str, spec: &mut MachineSpec) {
    for line in status.lines() {
        let Some((k, v)) = line.split_once(":\t") else { continue };
        match k {
            "Uid" => {
                if let Some(uid) = v.split_whitespace().nth(1).and_then(|u| u.parse().ok()) {
                    spec.user.uid = uid;
                }
            }
            "CapEff" => {
                if let Ok(mask) = u64::from_str_radix(v.trim(), 16) {
                    spec.user.caps = CapSet::from_mask(mask);
                }
            }
            _ => {}
        }
    }
}
