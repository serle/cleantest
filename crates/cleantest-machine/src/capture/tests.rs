//! Tests of capture: a captured machine projects the host's values back.

use std::collections::BTreeMap;

use super::spec_from_host;
use crate::{
    conformance::{
        check, check_values,
        tests::{HOST_LIMITS, HOST_MEMINFO, HOST_STATUS},
    },
    machine::Machine,
    projections::ProcessView,
    rlimits::{CapSet, Limit, Rlimit},
    spec::{MachineSpec, PageSize},
    thp::ThpMode,
};

const NODE_MEMINFO: &str = "Node 0 MemTotal:       128865968 kB\nNode 0 MemFree:        61358856 kB\nNode 0 HugePages_Total:    12\nNode 0 HugePages_Free:     10\nNode 0 HugePages_Surp:      0\n";
const CMDLINE: &str = "BOOT_IMAGE=/vmlinuz-7.0.0-44-generic ro quiet isolcpus=4-19,36-51 default_hugepagesz=1G hugepagesz=1G hugepages=12\n";

fn host() -> BTreeMap<String, String> {
    [
        ("/proc/sys/kernel/osrelease", "7.0.0-44-generic\n"),
        ("/proc/version_signature", "Ubuntu 7.0.0-44.44-generic 7.0.14\n"),
        ("/proc/cmdline", CMDLINE),
        ("/proc/sys/kernel/io_uring_disabled", "0\n"),
        ("/proc/meminfo", HOST_MEMINFO),
        ("/proc/self/limits", HOST_LIMITS),
        ("/proc/self/status", HOST_STATUS),
        ("/proc/sys/vm/swappiness", "60\n"),
        ("/proc/sys/vm/nr_hugepages", "12\n"),
        ("/proc/sys/vm/lowmem_reserve_ratio", "256\t256\t32\t0\t0\n"),
        ("/sys/devices/system/node/online", "0\n"),
        ("/sys/devices/system/node/node0/cpulist", "0-63\n"),
        ("/sys/devices/system/node/node0/distance", "10\n"),
        ("/sys/devices/system/node/node0/meminfo", NODE_MEMINFO),
        ("/sys/devices/system/node/node0/hugepages/hugepages-1048576kB/nr_hugepages", "12\n"),
        ("/sys/devices/system/node/node0/hugepages/hugepages-1048576kB/free_hugepages", "10\n"),
        ("/sys/devices/system/node/node0/hugepages/hugepages-2048kB/nr_hugepages", "0\n"),
        ("/sys/devices/system/node/node0/hugepages/hugepages-2048kB/free_hugepages", "0\n"),
        ("/sys/devices/system/cpu/isolated", "4-19,36-51\n"),
        ("/sys/devices/system/cpu/online", "0-63\n"),
        ("/sys/kernel/mm/transparent_hugepage/enabled", "always [madvise] never\n"),
        ("/sys/kernel/mm/transparent_hugepage/defrag", "always defer defer+madvise [madvise] never\n"),
        ("/sys/kernel/mm/transparent_hugepage/shmem_enabled", "always within_size advise [never] deny force\n"),
        ("/sys/kernel/mm/ksm/run", "0\n"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .collect()
}

#[test]
fn a_capture_reads_the_hosts_facts() {
    let spec = spec_from_host(&host());
    assert_eq!(spec.kernel.release, "7.0.0-44-generic");
    assert_eq!(spec.numa.len(), 1);
    assert_eq!(spec.numa[0].cpus.to_string(), "0-63");
    assert_eq!(spec.numa[0].memory, 128_865_968 * 1024);
    let gib = spec.numa[0].hugepages.get(&PageSize::GIB1).copied().expect("the 1 GiB pool");
    assert_eq!((gib.nr, gib.used), (12, 2), "free pages become used = nr - free");
    assert!(spec.numa[0].hugepages.contains_key(&PageSize::MIB2), "a size with no pages still exists");
    assert!(spec.accounted);
    assert_eq!(spec.thp.shmem_enabled, ThpMode::Never);
    assert_eq!(spec.rlimits.nofile, Rlimit::values(524_288, 524_288));
    assert_eq!(
        spec.rlimits.stack,
        Rlimit {
            soft: Limit::Value(8 << 20),
            hard: Limit::Infinity
        }
    );
    assert_eq!((spec.user.uid, spec.user.caps), (1000, CapSet::EMPTY));
    assert_eq!(spec.vm.knobs.get("swappiness").map(String::as_str), Some("60"));
    assert!(!spec.vm.knobs.contains_key("nr_hugepages"));
    assert!(spec.vm.knobs.contains_key("lowmem_reserve_ratio"));
}

#[test]
fn the_captured_machine_projects_the_hosts_values() {
    let files = host();
    let m = Machine::new(spec_from_host(&files)).expect("a captured host is valid");
    let view = ProcessView::default();
    let real_free = "10\n";
    for (path, real) in files
        .iter()
        .map(|(p, t)| (p.as_str(), t.as_str()))
        .chain([("/sys/kernel/mm/hugepages/hugepages-1048576kB/free_hugepages", real_free)])
    {
        if path == "/proc/meminfo" {
            continue;
        }
        let Some(model) = m.project(path, &view).and_then(|p| p.text().map(str::to_owned)) else {
            panic!("{path} is projected")
        };
        // The fixtures hold only part of these files, so only their values are compared.
        if !matches!(path, "/proc/self/status" | "/sys/devices/system/node/node0/meminfo") {
            check(path, &model, real).unwrap_or_else(|e| panic!("{e}"));
        }
        check_values(path, &model, real).unwrap_or_else(|e| panic!("{e}"));
    }
    let meminfo = m.project("/proc/meminfo", &view).and_then(|p| p.text().map(str::to_owned)).expect("meminfo");
    check("/proc/meminfo", &meminfo, HOST_MEMINFO).unwrap_or_else(|e| panic!("{e}"));
    let host_free = HOST_MEMINFO.replace("HugePages_Free:       12", "HugePages_Free:       10");
    check_values("/proc/meminfo", &meminfo, &host_free).unwrap_or_else(|e| panic!("{e}"));
}

#[test]
fn an_empty_capture_is_the_default_host() {
    let spec = spec_from_host(&BTreeMap::new());
    assert_eq!(spec, MachineSpec::default());
}
