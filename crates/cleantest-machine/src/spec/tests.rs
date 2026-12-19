//! Tests of the declaration: the default host, page size spellings, and each refusal's key.

use super::{DeviceKind, DeviceSpec, MachineSpec, MountKind, MountSpec, NodeSpec, PageSize, PoolSpec, SpecError, validate};
use crate::{numa::CpuList, rlimits::Rlimit, thp::ThpMode};

#[test]
fn the_default_is_the_empty_host() {
    let s = MachineSpec::default();
    assert_eq!(s.kernel.release, "7.0.0");
    assert_eq!(s.numa.len(), 1);
    assert_eq!(s.numa[0].cpus.to_string(), "0-3");
    assert!(s.numa[0].hugepages.is_empty());
    assert!(!s.is_accounted());
    assert_eq!(s.user.uid, 0);
    assert_eq!(s.thp.enabled, ThpMode::Madvise);
    assert_eq!(s.cgroup.path(), "/test.slice/cleantest");
    validate(&s).expect("the default is valid");
}

#[test]
fn page_sizes_parse_in_every_spelling() {
    for (text, size) in [
        ("2MiB", PageSize::MIB2),
        ("1GiB", PageSize::GIB1),
        ("2048kB", PageSize::MIB2),
        ("hugepages-1048576kB", PageSize::GIB1),
        ("2MB", PageSize::MIB2),
        ("1G", PageSize::GIB1),
        ("2097152", PageSize::MIB2),
    ] {
        assert_eq!(text.parse::<PageSize>().expect(text), size, "{text}");
    }
    for bad in ["3MiB", "4096", "2XB", "", "MiB"] {
        assert!(bad.parse::<PageSize>().is_err(), "{bad}");
    }
    assert_eq!(PageSize::MIB2.sysfs_dir(), "hugepages-2048kB");
    assert_eq!(PageSize::GIB1.cgroup_name(), "1GB");
    assert_eq!(PageSize::GIB1.mount_option(), "1024M");
    assert_eq!(PageSize::GIB1.to_string(), "1GiB");
    assert_eq!(PageSize::from_kb(2048), Some(PageSize::MIB2));
}

fn with_pool(pool: PoolSpec) -> MachineSpec {
    let mut s = MachineSpec::default();
    s.numa[0].hugepages.insert(PageSize::MIB2, pool);
    s
}

fn refusal(s: &MachineSpec) -> SpecError {
    validate(s).expect_err("refused")
}

#[test]
fn a_pool_used_past_nr_is_refused_naming_the_key() {
    let e = refusal(&with_pool(PoolSpec { nr: 4, allocatable: None, used: 5 }));
    assert_eq!(e.key(), "numa[0].hugepages.2MiB.used");
    assert_eq!(e.to_string(), "numa[0].hugepages.2MiB.used: 5 exceeds numa[0].hugepages.2MiB.nr (4)");
}

#[test]
fn a_pool_above_allocatable_or_memory_is_refused() {
    assert_eq!(
        refusal(&with_pool(PoolSpec {
            nr: 10,
            allocatable: Some(8),
            used: 0
        }))
        .key(),
        "numa[0].hugepages.2MiB.nr"
    );
    assert_eq!(
        refusal(&with_pool(PoolSpec {
            nr: 1 << 20,
            allocatable: None,
            used: 0
        }))
        .key(),
        "numa[0].hugepages"
    );
}

#[test]
fn a_bad_kernel_key_is_refused_naming_the_key() {
    let mut s = MachineSpec::default();
    "seven".clone_into(&mut s.kernel.release);
    assert_eq!(refusal(&s).key(), "kernel.release");
    let mut s = MachineSpec::default();
    s.kernel.io_uring_disabled = 3;
    assert_eq!(refusal(&s).key(), "kernel.options.io_uring_disabled");
    let mut s = MachineSpec::default();
    s.kernel.config.insert("CONFIG_SECRETMEM".into(), 'x');
    assert_eq!(refusal(&s).key(), "kernel.config.CONFIG_SECRETMEM");
}

#[test]
fn cpu_lists_must_sit_in_the_nodes() {
    let mut s = MachineSpec::default();
    s.cpus.isolated = CpuList::range(2, 5);
    let e = refusal(&s);
    assert_eq!(e.key(), "cpus.isolated");
    assert!(e.to_string().contains("4-5"), "{e}");
    let mut s = MachineSpec::default();
    s.cpus.online = Some(CpuList::range(0, 1));
    s.cpus.isolated = CpuList::range(2, 2);
    assert_eq!(refusal(&s).key(), "cpus.isolated");
    let mut s = MachineSpec::default();
    s.cgroup.cpuset = Some(CpuList::range(9, 9));
    assert_eq!(refusal(&s).key(), "cgroup.cpuset");
    let mut s = MachineSpec::default();
    s.numa.push(NodeSpec {
        cpus: CpuList::range(3, 4),
        ..NodeSpec::default()
    });
    assert_eq!(refusal(&s).key(), "numa[1].cpus");
    let mut s = MachineSpec::default();
    s.numa[0].distances = vec![10, 20];
    assert_eq!(refusal(&s).key(), "numa[0].distances");
}

#[test]
fn modes_limits_and_places_are_checked() {
    let mut s = MachineSpec::default();
    s.thp.enabled = ThpMode::Defer;
    assert_eq!(refusal(&s).key(), "thp.enabled");
    let mut s = MachineSpec::default();
    s.vm.knobs.insert("swappiness".into(), "lots".into());
    assert_eq!(refusal(&s).key(), "vm.swappiness");
    let mut s = MachineSpec::default();
    s.rlimits.memlock = Rlimit::values(10, 5);
    assert_eq!(refusal(&s).key(), "rlimits.memlock");
    let mut s = MachineSpec::default();
    s.cgroup.path = Some("relative".into());
    assert_eq!(refusal(&s).key(), "cgroup.path");
    let mut s = MachineSpec::default();
    s.cgroup.ancestors.insert("/other.slice".into(), Default::default());
    assert_eq!(refusal(&s).key(), "cgroup.ancestors./other.slice");
    let mut s = MachineSpec::default();
    let shm = MountSpec {
        pagesize: None,
        size: None,
        ..MountSpec::at("/dev/shm", MountKind::Tmpfs)
    };
    s.mounts = vec![shm.clone(), shm];
    assert_eq!(refusal(&s).key(), "mounts[1].path");
    let mut s = with_pool(PoolSpec { nr: 1, allocatable: None, used: 0 });
    s.mounts = vec![MountSpec {
        pagesize: Some(PageSize::GIB1),
        size: None,
        ..MountSpec::at("/dev/hugepages", MountKind::Hugetlbfs)
    }];
    assert_eq!(refusal(&s).key(), "mounts[0].pagesize");
    let mut s = MachineSpec::default();
    let dev = DeviceSpec {
        kind: DeviceKind::Nic,
        pci: "0000:01:00.0".into(),
        vendor: 0x15b3,
        device: 0x101f,
        numa: Some(1),
        driver: None,
        interfaces: vec![],
        render_node: None,
        uuid: None,
    };
    s.devices = vec![dev.clone()];
    assert_eq!(refusal(&s).key(), "devices[0].numa");
    s.devices = vec![DeviceSpec {
        numa: None,
        pci: "01:00.0".into(),
        ..dev
    }];
    assert_eq!(refusal(&s).key(), "devices[0].pci");
}
