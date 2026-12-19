//! Tests of the machine: building, identities, a crash, and the limit and NUMA answers.

use crate::{
    errno::Errno,
    machine::Machine,
    numa::CpuList,
    pools::{ObjectKey, Slot},
    projections::ProcessView,
    rlimits::{CapSet, Credentials, Limit, Resource, Rlimit, SchedPolicy},
    spec::{MachineSpec, NodeSpec, PageSize, PoolSpec, SpecError},
    thp::ThpMode,
};

fn accounted(nr: u64, used: u64) -> Machine {
    let mut spec = MachineSpec::default();
    spec.numa[0].hugepages.insert(PageSize::MIB2, PoolSpec { nr, allocatable: None, used });
    Machine::new(spec).expect("a valid machine")
}

#[test]
fn the_default_machine_is_one_unaccounted_node_kernel_7_root() {
    let m = Machine::new(MachineSpec::default()).expect("valid");
    assert_eq!(m.release().numbers(), (7, 0, 0));
    assert!(m.at_least(7, 0));
    assert!(!m.pools().is_accounted());
    assert_eq!(m.online_cpus().to_string(), "0-3");
    assert_eq!(m.nodes(), [0]);
    assert!(m.is_root());
    assert_eq!(m.rlimits().get(Resource::Memlock), Rlimit::values(8 << 20, 8 << 20));
    assert_eq!(m.thp().enabled, ThpMode::Madvise);
    assert_eq!(m.knob("max_map_count"), Some("65530"));
}

#[test]
fn an_old_kernel_is_declarable_and_reported() {
    let mut spec = MachineSpec::default();
    "6.12.0".clone_into(&mut spec.kernel.release);
    let m = Machine::new(spec).expect("valid");
    assert!(!m.at_least(7, 0));
}

#[test]
fn a_refused_declaration_names_its_key() {
    let mut spec = MachineSpec::default();
    spec.numa[0].hugepages.insert(PageSize::MIB2, PoolSpec { nr: 1, allocatable: None, used: 2 });
    let err = Machine::new(spec).expect_err("refused");
    assert!(matches!(err, SpecError::Exceeds { .. }), "{err}");
    assert!(err.to_string().starts_with("numa[0].hugepages.2MiB.used"), "{err}");
}

#[test]
fn identities_derive_from_the_seed_and_the_boot() {
    let m = Machine::new(MachineSpec::default()).expect("valid");
    let same = Machine::new(MachineSpec::default()).expect("valid");
    assert_eq!(m.boot_id(), same.boot_id());
    let id = m.boot_id();
    assert_eq!(id.len(), 36);
    assert_eq!(&id[14..15], "4", "a version-4 UUID");
    assert_eq!(m.machine_id().len(), 32);
    let other = Machine::new(MachineSpec { seed: 7, ..MachineSpec::default() }).expect("valid");
    assert_ne!(other.boot_id(), id);
    assert_ne!(other.machine_id(), m.machine_id());
}

#[test]
fn a_crash_reboots_the_machine() {
    let mut m = accounted(10, 2);
    let view = ProcessView::default();
    let key = ObjectKey { dev: 30, ino: 9 };
    m.pools_mut().create_object(key, PageSize::MIB2, None, true).expect("created");
    m.pools_mut().fallocate(key, 0, 3).expect("allocated");
    m.write("/proc/sys/vm/nr_hugepages", b"20\n", &view).expect("root writes");
    m.write("/sys/kernel/mm/transparent_hugepage/enabled", b"never", &view).expect("root writes");
    m.write("/proc/sys/vm/swappiness", b"10", &view).expect("root writes");
    let (boot, shm) = (m.boot_id(), m.mount_of("/dev/shm").expect("shm"));
    let machine_id = m.machine_id();
    m.crash();
    assert_eq!(m.boot_generation(), 1);
    assert_ne!(m.boot_id(), boot);
    assert_eq!(m.machine_id(), machine_id);
    let p = m.pool(PageSize::MIB2, None).expect("the pool");
    assert_eq!((p.nr, p.free), (10, 8), "the pools return to their declaration");
    assert_eq!(m.pools().object(key), None, "RAM-backed objects are wiped");
    assert_eq!(m.thp().enabled, ThpMode::Madvise);
    assert_eq!(m.knob("swappiness"), Some("60"));
    let after = m.mount_of("/dev/shm").expect("shm");
    assert_eq!(after.mnt_id, shm.mnt_id);
    assert_ne!(after.unique_id, shm.unique_id);
}

#[test]
fn the_limit_checks_use_the_declared_user() {
    let mut spec = MachineSpec::default();
    spec.user.uid = 1000;
    spec.user.caps = CapSet::EMPTY;
    spec.rlimits.memlock = Rlimit::values(64 << 20, 64 << 20);
    let m = Machine::new(spec).expect("valid");
    assert!(!m.is_root());
    let mut limits = m.rlimits().clone();
    let user = Credentials { caps: m.caps(), limits: &limits };
    assert_eq!(user.check_mlock(60 << 20, 8 << 20), Err(Errno::ENOMEM));
    assert_eq!(user.check_sched_setscheduler(SchedPolicy::Fifo, 1), Err(Errno::EPERM));
    assert_eq!(user.check_setpriority(0, -1), Err(Errno::EACCES));
    assert_eq!(limits.set(Resource::Memlock, Rlimit::both(Limit::Infinity), m.caps()), Err(Errno::EPERM));
    assert_eq!(limits.set(Resource::Memlock, Rlimit::values(1, 64 << 20), m.caps()), Ok(()));
}

#[test]
fn a_nodemask_or_affinity_outside_the_machine_or_cpuset_is_einval() {
    let mut spec = MachineSpec::default();
    spec.numa.push(NodeSpec {
        cpus: CpuList::range(4, 7),
        ..NodeSpec::default()
    });
    spec.cpus.online = Some(CpuList::range(0, 5));
    spec.cgroup.cpuset = Some(CpuList::range(2, 7));
    let m = Machine::new(spec).expect("valid");
    assert_eq!(m.nodes(), [0, 1]);
    assert!(m.node_online(1) && !m.node_online(2));
    assert_eq!(m.check_nodemask(&[0, 1]), Ok(()));
    assert_eq!(m.check_nodemask(&[2]), Err(Errno::EINVAL));
    assert_eq!(m.check_nodemask(&[]), Err(Errno::EINVAL));
    assert_eq!(m.allowed_cpus().to_string(), "2-5");
    assert_eq!(m.check_affinity(&CpuList::range(0, 2)), Ok(()));
    assert_eq!(m.check_affinity(&CpuList::range(6, 7)), Err(Errno::EINVAL));
    assert_eq!(m.possible_cpus().to_string(), "0-7");
}

#[test]
fn the_default_page_size_follows_the_command_line() {
    let mut spec = MachineSpec::default();
    spec.numa[0].hugepages.insert(PageSize::GIB1, PoolSpec { nr: 2, allocatable: None, used: 0 });
    spec.numa[0].hugepages.insert(PageSize::MIB2, PoolSpec { nr: 2, allocatable: None, used: 0 });
    assert_eq!(Machine::new(spec.clone()).expect("valid").pools().default_size(), PageSize::MIB2);
    "default_hugepagesz=1G hugepagesz=1G".clone_into(&mut spec.kernel.cmdline);
    assert_eq!(Machine::new(spec).expect("valid").pools().default_size(), PageSize::GIB1);
}

#[test]
fn a_death_frees_through_the_machine() {
    let mut m = accounted(4, 0);
    let key = ObjectKey { dev: 30, ino: 1 };
    m.pools_mut().create_object(key, PageSize::MIB2, None, false).expect("created");
    m.pools_mut().hold(key, Slot(2)).expect("held");
    m.pools_mut().fallocate(key, 0, 4).expect("allocated");
    assert_eq!(m.pool(PageSize::MIB2, None).map(|p| p.free), Some(0));
    assert_eq!(m.pools_mut().release_slot(Slot(2)), vec![key]);
    assert_eq!(m.pool(PageSize::MIB2, None).map(|p| p.free), Some(4));
}

#[test]
fn merges_follow_ksm_run() {
    let mut m = Machine::new(MachineSpec::default()).expect("valid");
    assert!(m.merge(4, true).is_err());
    m.write("/sys/kernel/mm/ksm/run", b"1\n", &ProcessView::default()).expect("root writes");
    m.merge(4, true).expect("merges");
    assert_eq!(m.events().ksm_pages_sharing, 3);
    m.events_mut().oom_kill();
    assert_eq!(m.events().oom_kill, 1);
}
