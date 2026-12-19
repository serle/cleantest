//! Tests of the projections and writes: exact kernel formats, absent features, privilege.

use super::{ProcessView, Projection, SYSFS_FILE_SIZE, VmArea};
use crate::{
    errno::Errno,
    machine::Machine,
    numa::CpuList,
    pools::ObjectKey,
    rlimits::{CapSet, Limit, Resource, Rlimit},
    spec::{CgroupLimits, DeviceKind, DeviceSpec, HugetlbLimit, MachineSpec, MountKind, MountSpec, NodeSpec, PageSize, PoolSpec},
};

fn machine(spec: MachineSpec) -> Machine {
    Machine::new(spec).expect("a valid machine")
}

fn pooled() -> Machine {
    let mut spec = MachineSpec::default();
    spec.numa[0].hugepages.insert(
        PageSize::MIB2,
        PoolSpec {
            nr: 512,
            allocatable: Some(1024),
            used: 12,
        },
    );
    machine(spec)
}

fn read(m: &Machine, path: &str) -> String {
    m.project(path, &ProcessView::default())
        .and_then(|p| p.text().map(str::to_owned))
        .unwrap_or_else(|| panic!("{path} is a file"))
}

fn line<'a>(text: &'a str, key: &str) -> &'a str {
    text.lines().find(|l| l.starts_with(key)).unwrap_or_else(|| panic!("{key} in {text}"))
}

#[test]
fn meminfo_shows_the_pool_in_padded_columns() {
    let m = pooled();
    let text = read(&m, "/proc/meminfo");
    assert_eq!(line(&text, "MemTotal:"), "MemTotal:       16777216 kB");
    assert_eq!(line(&text, "HugePages_Total:"), "HugePages_Total:     512");
    assert_eq!(line(&text, "HugePages_Free:"), "HugePages_Free:      500");
    assert_eq!(line(&text, "HugePages_Rsvd:"), "HugePages_Rsvd:        0");
    assert_eq!(line(&text, "HugePages_Surp:"), "HugePages_Surp:        0");
    assert_eq!(line(&text, "Hugepagesize:"), "Hugepagesize:       2048 kB");
    assert_eq!(line(&text, "Hugetlb:"), "Hugetlb:         1048576 kB");
    assert_eq!(line(&text, "HardwareCorrupted:"), "HardwareCorrupted:     0 kB");
    assert_eq!(text.lines().count(), 60, "the 7.0 kernel's key set");
    assert_eq!(m.project("/proc/meminfo", &ProcessView::default()), Some(Projection::File { text, size: 0 }));
}

#[test]
fn one_fact_shows_the_same_through_every_door() {
    let mut m = pooled();
    let key = ObjectKey { dev: 30, ino: 1 };
    m.pools_mut().create_object(key, PageSize::MIB2, None, false).expect("created");
    m.pools_mut().reserve(key, 100).expect("reserved");
    m.pools_mut().touch(key, 0..40).expect("touched");
    let free = "460\n";
    assert_eq!(read(&m, "/sys/kernel/mm/hugepages/hugepages-2048kB/free_hugepages"), free);
    assert_eq!(read(&m, "/sys/devices/system/node/node0/hugepages/hugepages-2048kB/free_hugepages"), free);
    assert_eq!(read(&m, "/sys/kernel/mm/hugepages/hugepages-2048kB/resv_hugepages"), "60\n");
    assert_eq!(line(&read(&m, "/proc/meminfo"), "HugePages_Free:"), "HugePages_Free:      460");
    assert_eq!(line(&read(&m, "/sys/devices/system/node/node0/meminfo"), "Node 0 HugePages_Free:"), "Node 0 HugePages_Free:    460");
    assert_eq!(read(&m, "/proc/sys/vm/nr_hugepages"), "512\n");
    let hugetlb_current = read(&m, "/sys/fs/cgroup/test.slice/cleantest/hugetlb.2MB.current");
    assert_eq!(hugetlb_current, format!("{}\n", 40u64 << 21));
}

#[test]
fn sysfs_files_are_4096_bytes_and_proc_files_0() {
    let m = pooled();
    let v = ProcessView::default();
    assert!(matches!(
        m.project("/sys/kernel/mm/hugepages/hugepages-2048kB/nr_hugepages", &v),
        Some(Projection::File { size: SYSFS_FILE_SIZE, .. })
    ));
    assert!(matches!(m.project("/proc/sys/vm/nr_hugepages", &v), Some(Projection::File { size: 0, .. })));
    assert!(matches!(m.project("/etc/machine-id", &v), Some(Projection::File { size: 33, .. })));
}

#[test]
fn absent_features_are_absent_files() {
    let m = pooled();
    let v = ProcessView::default();
    assert_eq!(m.project("/sys/kernel/mm/hugepages/hugepages-1048576kB/nr_hugepages", &v), None);
    assert_eq!(m.project("/sys/kernel/mm/hugepages", &v), Some(Projection::Dir(vec!["hugepages-2048kB".into()])));
    assert_eq!(m.project("/sys/devices/system/node/node1", &v), None);
    assert_eq!(m.project("/proc/version_signature", &v), None);
    assert_eq!(m.project("/proc/nonexistent", &v), None);
    assert_eq!(m.project("relative/path", &v), None);
    let unaccounted = machine(MachineSpec::default());
    assert_eq!(read(&unaccounted, "/sys/kernel/mm/hugepages/hugepages-1048576kB/free_hugepages"), "4294967295\n");
}

#[test]
fn nodes_and_cpus_project_their_lists() {
    let mut spec = MachineSpec::default();
    spec.numa.push(NodeSpec {
        cpus: CpuList::range(4, 7),
        memory: 0,
        ..NodeSpec::default()
    });
    spec.cpus.isolated = CpuList::range(2, 3);
    let m = machine(spec);
    assert_eq!(read(&m, "/sys/devices/system/node/online"), "0-1\n");
    assert_eq!(read(&m, "/sys/devices/system/node/has_memory"), "0\n");
    assert_eq!(read(&m, "/sys/devices/system/node/node1/cpulist"), "4-7\n");
    assert_eq!(read(&m, "/sys/devices/system/node/node0/distance"), "10 20\n");
    assert_eq!(read(&m, "/sys/devices/system/cpu/online"), "0-7\n");
    assert_eq!(read(&m, "/sys/devices/system/cpu/isolated"), "2-3\n");
    assert_eq!(read(&machine(MachineSpec::default()), "/sys/devices/system/cpu/isolated"), "\n");
}

#[test]
fn thp_ksm_and_kernel_identity_files_read_as_the_kernel_writes_them() {
    let mut spec = MachineSpec::default();
    spec.kernel.version_signature = Some("Ubuntu 7.0.0-44.44-generic 7.0.14".into());
    "quiet isolcpus=2-3".clone_into(&mut spec.kernel.cmdline);
    let m = machine(spec);
    assert_eq!(read(&m, "/sys/kernel/mm/transparent_hugepage/enabled"), "always [madvise] never\n");
    assert_eq!(read(&m, "/sys/kernel/mm/transparent_hugepage/defrag"), "always defer defer+madvise [madvise] never\n");
    assert_eq!(read(&m, "/sys/kernel/mm/transparent_hugepage/hpage_pmd_size"), "2097152\n");
    assert_eq!(read(&m, "/sys/kernel/mm/ksm/run"), "0\n");
    assert_eq!(read(&m, "/sys/kernel/mm/ksm/pages_sharing"), "0\n");
    assert_eq!(read(&m, "/proc/sys/kernel/osrelease"), "7.0.0\n");
    assert_eq!(read(&m, "/proc/sys/kernel/io_uring_disabled"), "0\n");
    assert_eq!(read(&m, "/proc/sys/kernel/random/boot_id"), format!("{}\n", m.boot_id()));
    assert_eq!(read(&m, "/proc/version_signature"), "Ubuntu 7.0.0-44.44-generic 7.0.14\n");
    assert_eq!(read(&m, "/proc/cmdline"), "quiet isolcpus=2-3\n");
    assert_eq!(read(&m, "/etc/machine-id"), format!("{}\n", m.machine_id()));
}

#[test]
fn per_process_files_describe_the_view() {
    let mut spec = MachineSpec::default();
    spec.user.uid = 1000;
    spec.user.caps = CapSet::EMPTY;
    let m = machine(spec);
    let mut limits = m.rlimits().clone();
    limits.insert(Resource::Memlock, Rlimit::values(65_536, 65_536));
    let view = ProcessView {
        locked_bytes: 8192,
        hugetlb_bytes: 4 << 20,
        rlimits: Some(limits),
        ..ProcessView::default()
    };
    let status = m.project("/proc/self/status", &view).and_then(|p| p.text().map(str::to_owned)).expect("status");
    assert_eq!(line(&status, "Pid:"), "Pid:\t4100");
    assert_eq!(line(&status, "Uid:"), "Uid:\t1000\t1000\t1000\t1000");
    assert_eq!(line(&status, "VmLck:"), "VmLck:\t       8 kB");
    assert_eq!(line(&status, "HugetlbPages:"), "HugetlbPages:\t    4096 kB");
    assert_eq!(line(&status, "CapEff:"), "CapEff:\t0000000000000000");
    assert_eq!(line(&status, "CapBnd:"), "CapBnd:\t000001ffffffffff");
    assert_eq!(line(&status, "Cpus_allowed:"), "Cpus_allowed:\tf");
    assert_eq!(line(&status, "Cpus_allowed_list:"), "Cpus_allowed_list:\t0-3");
    let limits = m.project("/proc/4100/limits", &view).and_then(|p| p.text().map(str::to_owned)).expect("limits");
    assert_eq!(line(&limits, "Max locked memory"), "Max locked memory         65536                65536                bytes     ");
    assert_eq!(read(&m, "/proc/self/cgroup"), "0::/test.slice/cleantest\n");
    assert_eq!(m.project("/proc/self", &view), Some(Projection::Link("4100".into())));
    assert_eq!(m.project("/proc/4101/status", &view), None);
    assert_eq!(m.project("/proc/thread-self/status", &view), m.project("/proc/4100/task/4100/status", &view));
    assert!(m.project("/proc/4100/task/4100/status", &view).is_some());
}

#[test]
fn mounts_list_the_model_mounts() {
    let mut spec = MachineSpec::default();
    spec.numa[0].hugepages.insert(PageSize::GIB1, PoolSpec { nr: 1, allocatable: None, used: 0 });
    spec.mounts.push(MountSpec {
        pagesize: Some(PageSize::GIB1),
        size: None,
        ..MountSpec::at("/dev/hugepages", MountKind::Hugetlbfs)
    });
    let m = machine(spec);
    let mounts = read(&m, "/proc/self/mounts");
    assert!(mounts.contains("tmpfs /dev/shm tmpfs rw,nosuid,nodev,inode64 0 0\n"), "{mounts}");
    assert!(mounts.contains("hugetlbfs /dev/hugepages hugetlbfs rw,nosuid,nodev,relatime,pagesize=1024M 0 0\n"), "{mounts}");
    assert!(read(&m, "/proc/filesystems").contains("nodev\thugetlbfs\n"));
}

#[test]
fn the_cgroup_tree_has_real_places() {
    let mut spec = MachineSpec::default();
    spec.numa[0].hugepages.insert(PageSize::GIB1, PoolSpec { nr: 2, allocatable: None, used: 0 });
    spec.cgroup.memory_max = Limit::Value(1 << 30);
    spec.cgroup.hugetlb.insert(
        PageSize::GIB1,
        HugetlbLimit {
            current: 1 << 30,
            ..HugetlbLimit::default()
        },
    );
    spec.cgroup.ancestors.insert(
        "/test.slice".into(),
        CgroupLimits {
            memory_high: Limit::Value(1 << 31),
            ..Default::default()
        },
    );
    let mut m = machine(spec);
    assert_eq!(read(&m, "/sys/fs/cgroup/test.slice/cleantest/memory.max"), "1073741824\n");
    assert_eq!(read(&m, "/sys/fs/cgroup/test.slice/cleantest/memory.high"), "max\n");
    assert_eq!(read(&m, "/sys/fs/cgroup/test.slice/memory.high"), "2147483648\n");
    assert_eq!(read(&m, "/sys/fs/cgroup/test.slice/memory.max"), "max\n");
    assert_eq!(m.project("/sys/fs/cgroup/memory.max", &ProcessView::default()), None, "the root has no limit files");
    assert_eq!(read(&m, "/sys/fs/cgroup/cpuset.cpus.effective"), "0-3\n");
    let key = ObjectKey { dev: 31, ino: 1 };
    m.pools_mut().create_object(key, PageSize::GIB1, None, false).expect("created");
    m.pools_mut().fallocate(key, 0, 1).expect("allocated");
    assert_eq!(read(&m, "/sys/fs/cgroup/test.slice/cleantest/hugetlb.1GB.current"), format!("{}\n", 2u64 << 30));
    let Some(Projection::Dir(entries)) = m.project("/sys/fs/cgroup/test.slice", &ProcessView::default()) else {
        panic!("a directory")
    };
    assert!(entries.contains(&"cleantest".to_owned()) && entries.contains(&"memory.max".to_owned()));
}

#[test]
fn devices_project_pci_and_net() {
    let mut spec = MachineSpec::default();
    spec.devices.push(DeviceSpec {
        kind: DeviceKind::Nic,
        pci: "0000:01:00.0".into(),
        vendor: 0x15b3,
        device: 0x101f,
        numa: None,
        driver: Some("mlx5_core".into()),
        interfaces: vec!["eth0".into()],
        render_node: None,
        uuid: None,
    });
    let m = machine(spec);
    let v = ProcessView::default();
    assert_eq!(read(&m, "/sys/bus/pci/devices/0000:01:00.0/vendor"), "0x15b3\n");
    assert_eq!(read(&m, "/sys/bus/pci/devices/0000:01:00.0/numa_node"), "-1\n");
    assert_eq!(
        m.project("/sys/bus/pci/devices/0000:01:00.0/driver", &v),
        Some(Projection::Link("../../../bus/pci/drivers/mlx5_core".into()))
    );
    assert_eq!(m.project("/sys/class/net/eth0/device", &v), Some(Projection::Link("../../../0000:01:00.0".into())));
    assert_eq!(m.project("/sys/class/net", &v), Some(Projection::Dir(vec!["eth0".into(), "lo".into()])));
    assert_eq!(m.project("/sys/bus/pci/devices/0000:02:00.0", &v), None);
}

#[test]
fn a_render_node_is_found_by_its_device_number() {
    let mut spec = MachineSpec::default();
    spec.devices.push(DeviceSpec {
        kind: DeviceKind::Gpu,
        pci: "0000:41:00.0".into(),
        vendor: 0x10de,
        device: 0x27b8,
        numa: None,
        driver: None,
        interfaces: Vec::new(),
        render_node: Some("node129".into()),
        uuid: None,
    });
    let m = machine(spec);
    let v = ProcessView::default();
    assert_eq!(m.project("/sys/dev/char", &v), Some(Projection::Dir(vec!["226:129".into()])));
    assert_eq!(m.project("/sys/dev/char/226:129/device/drm", &v), Some(Projection::Dir(vec!["node129".into()])));
    assert_eq!(m.project("/sys/dev/char/226:128/device/drm", &v), None, "a number no node has");
    assert_eq!(machine(MachineSpec::default()).project("/sys/dev/char", &v), None, "a machine with no such node");
}

#[test]
fn nr_hugepages_writes_are_commands_with_partial_success() {
    let mut m = pooled();
    let v = ProcessView::default();
    assert_eq!(m.write("/proc/sys/vm/nr_hugepages", b"4096\n", &v), Ok(5));
    assert_eq!(read(&m, "/proc/sys/vm/nr_hugepages"), "1024\n");
    assert_eq!(m.write("/sys/kernel/mm/hugepages/hugepages-2048kB/nr_hugepages", b"100", &v), Ok(3));
    assert_eq!(read(&m, "/sys/kernel/mm/hugepages/hugepages-2048kB/nr_hugepages"), "100\n");
    assert_eq!(m.write("/sys/devices/system/node/node0/hugepages/hugepages-2048kB/nr_hugepages", b"0", &v), Ok(1));
    assert_eq!(read(&m, "/sys/kernel/mm/hugepages/hugepages-2048kB/nr_hugepages"), "12\n", "the used pages stay");
}

#[test]
fn bad_writes_answer_as_the_kernel() {
    let mut m = pooled();
    let v = ProcessView::default();
    for bad in [&b"x"[..], b"", b"\n", b" 5", b"-1", b"5\n\n"] {
        assert_eq!(m.write("/proc/sys/vm/nr_hugepages", bad, &v), Err(Errno::EINVAL), "{bad:?}");
    }
    assert_eq!(m.write("/sys/kernel/mm/transparent_hugepage/enabled", b"defer", &v), Err(Errno::EINVAL));
    assert_eq!(m.write("/sys/kernel/mm/hugepages/hugepages-2048kB/free_hugepages", b"1", &v), Err(Errno::EACCES));
    assert_eq!(m.write("/proc/sys/kernel/osrelease", b"8.0", &v), Err(Errno::EACCES));
    assert_eq!(m.write("/sys/kernel/mm/hugepages/hugepages-1048576kB/nr_hugepages", b"1", &v), Err(Errno::ENOENT));
    assert_eq!(m.write("/sys/kernel/mm/hugepages", b"1", &v), Err(Errno::EISDIR));
    let mut spec = MachineSpec::default();
    spec.user.uid = 1000;
    let mut user = machine(spec);
    assert_eq!(user.write("/proc/sys/vm/nr_hugepages", b"1", &v), Err(Errno::EACCES));
    assert_eq!(
        user.write("/sys/fs/cgroup/test.slice/cleantest/memory.max", b"8193\n", &v),
        Ok(5),
        "a delegated cgroup is the SUT's to write"
    );
    assert_eq!(read(&user, "/sys/fs/cgroup/test.slice/cleantest/memory.max"), "8192\n");
}

#[test]
fn knob_and_mode_writes_take_effect() {
    let mut m = machine(MachineSpec::default());
    let v = ProcessView::default();
    m.write("/sys/kernel/mm/transparent_hugepage/enabled", b"always\n", &v).expect("written");
    assert_eq!(read(&m, "/sys/kernel/mm/transparent_hugepage/enabled"), "[always] madvise never\n");
    m.write("/proc/sys/vm/compaction_proactiveness", b"0", &v).expect("written");
    assert_eq!(read(&m, "/proc/sys/vm/compaction_proactiveness"), "0\n");
    m.write("/proc/sys/kernel/io_uring_disabled", b"2", &v).expect("written");
    assert_eq!(read(&m, "/proc/sys/kernel/io_uring_disabled"), "2\n");
    assert_eq!(m.write("/proc/sys/kernel/io_uring_disabled", b"3", &v), Err(Errno::EINVAL));
    m.write("/sys/kernel/mm/ksm/pages_to_scan", b"500", &v).expect("written");
    assert_eq!(read(&m, "/sys/kernel/mm/ksm/pages_to_scan"), "500\n");
    assert!(
        m.project("/proc/sys/vm", &v)
            .is_some_and(|p| matches!(p, Projection::Dir(ref d) if d.contains(&"nr_hugepages".to_owned()) && !d.iter().any(|e| e.contains('/'))))
    );
}

#[test]
fn maps_and_smaps_list_the_views_mappings() {
    let m = machine(MachineSpec::default());
    let view = ProcessView {
        mappings: vec![
            VmArea {
                start: 0x7f00_0000_0000,
                end: 0x7f00_0000_4000,
                read: true,
                write: true,
                exec: false,
                shared: false,
                name: String::new(),
                file: (0, 0),
                locked: true,
                huge_page: None,
            },
            VmArea {
                start: 0x7f00_0020_0000,
                end: 0x7f00_0040_0000,
                read: true,
                write: true,
                exec: false,
                shared: true,
                name: "/memfd:pool (deleted)".into(),
                file: (1, 7),
                locked: false,
                huge_page: Some(2 << 20),
            },
        ],
        ..ProcessView::default()
    };
    let maps = m.project("/proc/self/maps", &view).and_then(|p| p.text().map(str::to_owned)).expect("maps");
    let mut lines = maps.lines();
    assert_eq!(lines.next(), Some("7f0000000000-7f0000004000 rw-p 00000000 00:00 0"));
    assert!(
        lines
            .next()
            .is_some_and(|l| l.starts_with("7f0000200000-7f0000400000 rw-s 00000000 00:01 7 ") && l.ends_with(" /memfd:pool (deleted)"))
    );
    let smaps = m.project("/proc/self/smaps", &view).and_then(|p| p.text().map(str::to_owned)).expect("smaps");
    assert_eq!(line(&smaps, "Size:"), "Size:                 16 kB");
    assert_eq!(line(&smaps, "Locked:"), "Locked:               16 kB");
    assert_eq!(line(&smaps, "VmFlags:"), "VmFlags: rd wr mr mw me lo ");
    let huge = smaps.split("7f0000200000").nth(1).expect("the second entry");
    assert_eq!(line(huge, "KernelPageSize:"), "KernelPageSize:     2048 kB");
    assert_eq!(line(huge, "VmFlags:"), "VmFlags: rd wr sh mr mw me ms ht ");
}

#[test]
fn a_maps_line_pads_a_low_address_to_eight_digits() {
    let m = machine(MachineSpec::default());
    let view = ProcessView {
        mappings: vec![VmArea {
            start: 0x0100_0000,
            end: 0x0100_1000,
            read: true,
            write: true,
            exec: false,
            shared: false,
            name: String::new(),
            file: (0, 0),
            locked: false,
            huge_page: None,
        }],
        ..ProcessView::default()
    };
    let maps = m.project("/proc/self/maps", &view).and_then(|p| p.text().map(str::to_owned)).expect("maps");
    assert_eq!(maps.lines().next(), Some("01000000-01001000 rw-p 00000000 00:00 0"));
}
