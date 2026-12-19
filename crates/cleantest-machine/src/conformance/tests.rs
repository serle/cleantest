//! Tests of the conformance checks against texts read from a 7.0 host.

use super::{Shape, check, check_values, shape_of};
use crate::{
    machine::Machine,
    projections::ProcessView,
    spec::{MachineSpec, PageSize, PoolSpec},
};

pub(crate) const HOST_MEMINFO: &str = "MemTotal:       128865968 kB\nMemFree:        61359360 kB\nMemAvailable:   91484456 kB\nBuffers:         3162832 kB\nCached:         24409888 kB\nSwapCached:       960864 kB\nActive:         14846228 kB\nInactive:       26292248 kB\nActive(anon):   12852616 kB\nInactive(anon):   999196 kB\nActive(file):    1993612 kB\nInactive(file): 25293052 kB\nUnevictable:        9556 kB\nMlocked:            9652 kB\nSwapTotal:       8388604 kB\nSwapFree:        5500976 kB\nZswap:                 0 kB\nZswapped:              0 kB\nDirty:           1825388 kB\nWriteback:             0 kB\nAnonPages:      13530400 kB\nMapped:          1051656 kB\nShmem:            275660 kB\nKReclaimable:    4070800 kB\nSlab:            5320768 kB\nSReclaimable:    4070800 kB\nSUnreclaim:      1249968 kB\nKernelStack:       67872 kB\nPageTables:       257552 kB\nSecPageTables:      3324 kB\nNFS_Unstable:          0 kB\nBounce:                0 kB\nWritebackTmp:          0 kB\nCommitLimit:    66530132 kB\nCommitted_AS:   55469720 kB\nVmallocTotal:   13743895347199 kB\nVmallocUsed:      341400 kB\nVmallocChunk:          0 kB\nPercpu:           201984 kB\nHardwareCorrupted:     0 kB\nAnonHugePages:         0 kB\nShmemHugePages:        0 kB\nShmemPmdMapped:        0 kB\nFileHugePages:    985088 kB\nFilePmdMapped:      2048 kB\nCmaTotal:              0 kB\nCmaFree:               0 kB\nUnaccepted:            0 kB\nBalloon:               0 kB\nGPUActive:             0 kB\nGPUReclaim:            0 kB\nHugePages_Total:      12\nHugePages_Free:       12\nHugePages_Rsvd:        5\nHugePages_Surp:        0\nHugepagesize:    1048576 kB\nHugetlb:        12582912 kB\nDirectMap4k:    63011648 kB\nDirectMap2M:    53774336 kB\nDirectMap1G:    16777216 kB\n";

pub(crate) const HOST_LIMITS: &str = "Limit                     Soft Limit           Hard Limit           Units     \nMax cpu time              unlimited            unlimited            seconds   \nMax file size             unlimited            unlimited            bytes     \nMax data size             unlimited            unlimited            bytes     \nMax stack size            8388608              unlimited            bytes     \nMax core file size        0                    unlimited            bytes     \nMax resident set          unlimited            unlimited            bytes     \nMax processes             453797               453797               processes \nMax open files            524288               524288               files     \nMax locked memory         8388608              8388608              bytes     \nMax address space         unlimited            unlimited            bytes     \nMax file locks            unlimited            unlimited            locks     \nMax pending signals       453797               453797               signals   \nMax msgqueue size         819200               819200               bytes     \nMax nice priority         0                    0                    \nMax realtime priority     0                    0                    \nMax realtime timeout      unlimited            unlimited            us        \n";

pub(crate) const HOST_STATUS: &str = "Name:\tcat\nUmask:\t0002\nState:\tR (running)\nTgid:\t1063291\nNgid:\t0\nPid:\t1063291\nPPid:\t1063290\nTracerPid:\t0\nUid:\t1000\t1000\t1000\t1000\nGid:\t1000\t1000\t1000\t1000\nFDSize:\t64\nGroups:\t4 24 27 \nNStgid:\t1063291\nNSpid:\t1063291\nNSpgid:\t1063290\nNSsid:\t1063290\nKthread:\t0\nVmPeak:\t   17788 kB\nVmLck:\t       0 kB\nVmPin:\t       0 kB\nHugetlbPages:\t       0 kB\nThreads:\t1\nCapInh:\t0000000800000000\nCapPrm:\t0000000000000000\nCapEff:\t0000000000000000\nCapBnd:\t000001ffffffffff\nCapAmb:\t0000000000000000\nNoNewPrivs:\t0\nSeccomp:\t0\nCpus_allowed:\tfff0000f,fff0000f\nCpus_allowed_list:\t0-3,20-35,52-63\nMems_allowed_list:\t0\n";

fn model(path: &str) -> String {
    let mut spec = MachineSpec::default();
    spec.numa[0].hugepages.insert(PageSize::MIB2, PoolSpec { nr: 4, allocatable: None, used: 0 });
    let m = Machine::new(spec).expect("valid");
    m.project(path, &ProcessView::default()).and_then(|p| p.text().map(str::to_owned)).expect("a file")
}

#[test]
fn shapes_follow_the_file_name() {
    assert_eq!(shape_of("/proc/meminfo"), Shape::Meminfo);
    assert_eq!(shape_of("/sys/devices/system/node/node0/cpulist"), Shape::Cpulist);
    assert_eq!(shape_of("/sys/kernel/mm/hugepages/hugepages-2048kB/free_hugepages"), Shape::Number);
    assert_eq!(shape_of("/sys/kernel/mm/transparent_hugepage/defrag"), Shape::Thp);
    assert_eq!(shape_of("/proc/self/limits"), Shape::Limits);
    assert_eq!(shape_of("/proc/cmdline"), Shape::Lines);
}

#[test]
fn the_models_formats_match_the_hosts() {
    check("/proc/meminfo", &model("/proc/meminfo"), HOST_MEMINFO).expect("meminfo format");
    check("/proc/self/limits", &model("/proc/self/limits"), HOST_LIMITS).expect("limits format");
    check("/proc/self/status", &model("/proc/self/status"), HOST_STATUS).expect("status format");
    check(
        "/sys/kernel/mm/transparent_hugepage/defrag",
        &model("/sys/kernel/mm/transparent_hugepage/defrag"),
        "always defer defer+madvise [madvise] never\n",
    )
    .expect("thp format");
    check("/sys/devices/system/cpu/isolated", &model("/sys/devices/system/cpu/isolated"), "4-19,36-51\n").expect("cpulist format");
    check("/sys/devices/system/node/node0/distance", &model("/sys/devices/system/node/node0/distance"), "10\n").expect("distance format");
    check("/proc/sys/kernel/random/boot_id", &model("/proc/sys/kernel/random/boot_id"), "f6227198-6e20-43e8-a91e-2a9ac5b8ca96\n").expect("uuid");
    check("/etc/machine-id", &model("/etc/machine-id"), "cb17e6bfb4274c178d3a388a921a7c0b\n").expect("machine id");
}

#[test]
fn a_format_difference_is_named() {
    let shifted = HOST_MEMINFO.replace("MemFree:        61359360 kB", "MemFree:       61359360 kB");
    let e = check("/proc/meminfo", HOST_MEMINFO, &shifted).expect_err("column moved");
    assert_eq!((e.line, e.what), (Some(2), "column layout"));
    let reordered = HOST_MEMINFO.replacen("MemFree:", "MemFrei:", 1);
    assert_eq!(check("/proc/meminfo", HOST_MEMINFO, &reordered).expect_err("key").what, "key");
    assert!(check("/sys/kernel/mm/transparent_hugepage/enabled", "always [madvise] never\n", "[always] madvise\n").is_err());
    assert!(check("/sys/devices/system/cpu/online", "0-3\n", "0-3").is_err());
    let e = check("/proc/self/status", "Bogus:\t1\n", HOST_STATUS).expect_err("unknown key");
    assert!(e.to_string().contains("Bogus"), "{e}");
    let short_limits: String = HOST_LIMITS.lines().take(5).map(|l| format!("{l}\n")).collect();
    assert_eq!(check("/proc/self/limits", &short_limits, HOST_LIMITS).expect_err("rows").what, "row count");
}

#[test]
fn value_checks_compare_what_capture_reproduces() {
    check_values("/sys/kernel/mm/hugepages/hugepages-2048kB/nr_hugepages", "4\n", "4\n").expect("equal");
    assert!(check_values("/sys/kernel/mm/hugepages/hugepages-2048kB/free_hugepages", "4\n", "3\n").is_err());
    check_values("/sys/kernel/mm/hugepages/hugepages-2048kB/resv_hugepages", "0\n", "5\n").expect("Rsvd is not captured");
    assert!(check_values("/sys/kernel/mm/transparent_hugepage/enabled", "always [madvise] never\n", "[always] madvise never\n").is_err());
    check_values("/sys/devices/system/cpu/online", "0-3\n", "0,1,2,3\n").expect("the same CPUs");
    let other = HOST_MEMINFO.replace("HugePages_Free:       12", "HugePages_Free:       11");
    assert!(check_values("/proc/meminfo", &other, HOST_MEMINFO).is_err());
    let rsvd = HOST_MEMINFO.replace("HugePages_Rsvd:        5", "HugePages_Rsvd:        0");
    check_values("/proc/meminfo", &rsvd, HOST_MEMINFO).expect("Rsvd is not compared");
    check_values("/proc/self/limits", HOST_LIMITS, HOST_LIMITS).expect("limits");
}
