//! Tests of the limits' rules and the `/proc/self/limits` layout.

use super::{Cap, CapSet, Credentials, Limit, Resource, Rlimit, Rlimits, SchedPolicy};
use crate::errno::Errno;

fn limits(memlock: u64, rtprio: u64, nice: u64) -> Rlimits {
    let mut l = Rlimits::kernel_defaults(16 << 30);
    l.insert(Resource::Memlock, Rlimit::values(memlock, memlock));
    l.insert(Resource::Rtprio, Rlimit::values(rtprio, rtprio));
    l.insert(Resource::Nice, Rlimit::values(nice, nice));
    l
}

#[test]
fn mlock_is_charged_against_the_limit_without_cap_ipc_lock() {
    let l = limits(64 << 20, 0, 0);
    let user = Credentials { caps: CapSet::EMPTY, limits: &l };
    assert_eq!(user.check_mlock(0, 64 << 20), Ok(()));
    assert_eq!(user.check_mlock(32 << 20, 33 << 20), Err(Errno::ENOMEM));
    let root = Credentials {
        caps: CapSet::EMPTY.with(Cap::IPC_LOCK),
        limits: &l,
    };
    assert_eq!(root.check_mlock(0, 1 << 40), Ok(()));
    let zero = limits(0, 0, 0);
    assert_eq!(Credentials { caps: CapSet::EMPTY, limits: &zero }.check_mlock(0, 1), Err(Errno::EPERM));
}

#[test]
fn realtime_scheduling_needs_cap_sys_nice_or_rtprio() {
    let l = limits(0, 10, 0);
    let user = Credentials { caps: CapSet::EMPTY, limits: &l };
    assert_eq!(user.check_sched_setscheduler(SchedPolicy::Fifo, 10), Ok(()));
    assert_eq!(user.check_sched_setscheduler(SchedPolicy::Rr, 11), Err(Errno::EPERM));
    assert_eq!(user.check_sched_setscheduler(SchedPolicy::Fifo, 0), Err(Errno::EINVAL));
    assert_eq!(user.check_sched_setscheduler(SchedPolicy::Other, 0), Ok(()));
    assert_eq!(user.check_sched_setscheduler(SchedPolicy::Batch, 1), Err(Errno::EINVAL));
    let nice = Credentials {
        caps: CapSet::EMPTY.with(Cap::SYS_NICE),
        limits: &l,
    };
    assert_eq!(nice.check_sched_setscheduler(SchedPolicy::Fifo, 99), Ok(()));
}

#[test]
fn lowering_nice_needs_rlimit_nice_or_cap_sys_nice() {
    let none = limits(0, 0, 0);
    let user = Credentials { caps: CapSet::EMPTY, limits: &none };
    assert_eq!(user.check_setpriority(0, 5), Ok(()));
    assert_eq!(user.check_setpriority(0, -1), Err(Errno::EACCES));
    let some = limits(0, 0, 25);
    let user = Credentials { caps: CapSet::EMPTY, limits: &some };
    assert_eq!(user.check_setpriority(0, -5), Ok(()));
    assert_eq!(user.check_setpriority(0, -6), Err(Errno::EACCES));
    assert_eq!(Credentials { caps: CapSet::ALL, limits: &none }.check_setpriority(0, -20), Ok(()));
}

#[test]
fn setrlimit_follows_the_kernel() {
    let mut l = Rlimits::kernel_defaults(16 << 30);
    assert_eq!(l.set(Resource::Nofile, Rlimit::values(10, 5), CapSet::ALL), Err(Errno::EINVAL));
    assert_eq!(l.set(Resource::Nofile, Rlimit::values(100, 4096), CapSet::EMPTY), Ok(()));
    assert_eq!(l.set(Resource::Nofile, Rlimit::values(100, 8192), CapSet::EMPTY), Err(Errno::EPERM));
    assert_eq!(l.set(Resource::Nofile, Rlimit::values(100, 8192), CapSet::ALL), Ok(()));
    assert_eq!(l.set(Resource::Nofile, Rlimit::both(Limit::Infinity), CapSet::ALL), Err(Errno::EPERM));
    assert_eq!(
        l.set(
            Resource::Core,
            Rlimit {
                soft: Limit::Infinity,
                hard: Limit::Value(1)
            },
            CapSet::ALL
        ),
        Err(Errno::EINVAL)
    );
    assert_eq!(l.get(Resource::Nofile), Rlimit::values(100, 8192));
}

#[test]
fn the_limits_table_has_the_kernel_layout() {
    let text = Rlimits::kernel_defaults(16 << 30).render();
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 17);
    assert_eq!(lines[0], "Limit                     Soft Limit           Hard Limit           Units     ");
    assert_eq!(lines[4], "Max stack size            8388608              unlimited            bytes     ");
    assert_eq!(lines[14], "Max nice priority         0                    0                    ");
    assert_eq!(lines[9], "Max locked memory         8388608              8388608              bytes     ");
}

#[test]
fn capabilities_parse_and_mask() {
    assert_eq!("CAP_IPC_LOCK".parse::<Cap>(), Ok(Cap::IPC_LOCK));
    assert_eq!("sys_nice".parse::<Cap>(), Ok(Cap::SYS_NICE));
    assert!("CAP_FLY".parse::<Cap>().is_err());
    assert_eq!(CapSet::ALL.to_hex(), "000001ffffffffff");
    assert_eq!(CapSet::default(), CapSet::ALL);
    let set: CapSet = [Cap::IPC_LOCK].into_iter().collect();
    assert_eq!(set.to_hex(), "0000000000004000");
    assert_eq!(Cap::LAST.name(), "CAP_CHECKPOINT_RESTORE");
}
