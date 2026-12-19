//! The `os.*` journal lines a test author reads in every failure report, pinned: each call of a
//! world's `Os` journals one line naming what it touched as the program knows it (a mapping by
//! address and size, a descriptor by the object it names, a process by its PID), never the
//! typed call's argument dump. Addresses and inode numbers vary by run and are blanked.

use std::{
    ffi::{c_int, c_void},
    ptr,
};

use cleantest_contract::SimWorld;
use worldports::{
    Advice, HandBackError, Leak, MapFlags, MemPolicy, MemfdFlags, MlockAllFlags, MoveFlags, MsyncFlags, NodeMask, Prot, Rlimit, RlimitResource, SchedPolicy, Seals, Signal, Timestamp, prelude::*,
};

use crate::support::world_from;

const PAGE: usize = 4096;

/// `line` with every address (`0x` and six or more hex digits) as `0x_`, every socket's inode as
/// `socket:[_]` and a helper's real PID as `Pid(_)`: what varies from run to run.
fn blanked(line: &str) -> String {
    let mut out = String::new();
    let mut rest = line;
    while let Some(at) = rest.find("0x") {
        out.push_str(&rest[..at + 2]);
        rest = &rest[at + 2..];
        let digits = rest.find(|c: char| !c.is_ascii_hexdigit()).unwrap_or(rest.len());
        if digits >= 6 {
            out.push('_');
        } else {
            out.push_str(&rest[..digits]);
        }
        rest = &rest[digits..];
    }
    out.push_str(rest);
    while let Some(at) = out.find("socket:[").map(|a| a + "socket:[".len()) {
        let Some(end) = out[at..].find(']') else { break };
        if &out[at..at + end] == "_" {
            break;
        }
        out.replace_range(at..at + end, "_");
    }
    blank_digits(&out, "Pid(")
}

/// `text` with the digits after each `prefix` as `_`.
fn blank_digits(text: &str, prefix: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find(prefix) {
        out.push_str(&rest[..at + prefix.len()]);
        rest = &rest[at + prefix.len()..];
        let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        if digits > 0 {
            out.push('_');
        }
        rest = &rest[digits..];
    }
    out.push_str(rest);
    out
}

/// `w`'s `os.*` lines, blanked.
fn os_lines(w: &SimWorld) -> Vec<String> {
    let parts = ["os.", "net.", "signals.", "random."];
    w.journal().lines().iter().filter(|l| parts.iter().any(|p| l.starts_with(p))).map(|l| blanked(l)).collect()
}

/// A helper's body that does nothing: no thread-local, no lock, no memory of the caller's.
extern "C" fn quit(_: *mut c_void) -> c_int {
    0
}

#[track_caller]
fn pinned(got: &[String], want: &[&str]) {
    assert!(got == want, "the os.* lines changed; got:\n{}", got.join("\n"));
}

#[test]
#[cfg_attr(miri, ignore = "real syscalls")]
fn memory_calls_journal_the_mapping_by_address_and_size() {
    let w = world_from("{}", "os-journal-memory").expect("world");
    let os = w.os();
    let m = os.mmap_anon(4 * PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("mmap_anon");
    os.mprotect(&m, 0..PAGE, Prot::READ).expect("mprotect");
    os.madvise(&m, PAGE..2 * PAGE, Advice::WillNeed).expect("madvise");
    os.madvise_populate(&m, 2 * PAGE..3 * PAGE, true).expect("populate");
    os.mincore(&m, 0..PAGE, &mut [0]).expect("mincore");
    os.msync(&m, 0..PAGE, MsyncFlags::ASYNC).expect("msync");
    os.mlock(&m, 0..PAGE).expect("mlock");
    os.munlock(&m, 0..PAGE).expect("munlock");
    os.mlockall(MlockAllFlags::FUTURE).expect("mlockall");
    os.munlockall().expect("munlockall");
    os.set_mempolicy(MemPolicy::Default, Default::default(), &NodeMask::default()).expect("set_mempolicy");
    os.move_pages(None, &[m.as_ptr().addr()], None, &mut [0], MoveFlags::empty()).expect("move_pages");
    let stack = os.pthread_getattr_np().expect("pthread_getattr_np");
    os.mincore_stack(&stack, 0..PAGE, &mut [0]).expect("mincore_stack");
    let outside = os.munmap(m, 0..8 * PAGE).map(drop).map_err(|h| (h.error.raw_os_error(), h.value));
    let Err((Some(libc::EINVAL), m)) = outside else { panic!("a range past the mapping is EINVAL") };
    let u = os.munmap(m, PAGE..2 * PAGE).map_err(|h| h.error).expect("munmap");
    let (Some(head), Some(tail)) = (u.head, u.tail) else { panic!("a hole leaves both ends") };
    os.munmap_adjacent(vec![head, tail]).map_err(|h| h.error).expect_err("a hole between is EINVAL");
    let kept = os.mmap_anon(2 * PAGE, Prot::READ, MapFlags::PRIVATE).expect("mmap_anon");
    kept.leak();
    drop(os.mmap_anon(PAGE, Prot::READ, MapFlags::PRIVATE).expect("mmap_anon"));
    pinned(
        &os_lines(&w),
        &[
            "os.mmap_anon 16KiB Prot(READ | WRITE) MapFlags(PRIVATE) = 0x_ @0s",
            "os.mprotect 0x_+16KiB [0x0..0x1000] @0s",
            "os.madvise 0x_+16KiB [0x1000..0x2000] @0s",
            "os.madvise_populate 0x_+16KiB [0x2000..0x3000] @0s",
            "os.mincore 0x_+16KiB [0x0..0x1000] @0s",
            "os.msync 0x_+16KiB [0x0..0x1000] @0s",
            "os.mlock 0x_+16KiB [0x0..0x1000] @0s",
            "os.munlock 0x_+16KiB [0x0..0x1000] @0s",
            "os.mlockall MlockAllFlags(FUTURE) @0s",
            "os.munlockall @0s",
            "os.set_mempolicy Default MemPolicyFlags(0x0) {} @0s",
            "os.move_pages 1 pages @0s",
            "os.pthread_getattr_np @0s",
            "os.mincore_stack 0x_ [0x0..0x1000] @0s",
            "os.munmap 0x_+16KiB [0x0..0x8000] EINVAL @0s",
            "os.munmap 0x_+16KiB [0x1000..0x2000] @0s",
            "os.munmap_adjacent 2 runs 0x_+12KiB EINVAL @0s",
            "os.munmap 0x_+4KiB (drop) @0s",
            "os.munmap 0x_+8KiB (drop) @0s",
            "os.mmap_anon 8KiB Prot(READ) MapFlags(PRIVATE) = 0x_ @0s",
            "os.leak mapping 0x_+8KiB @0s",
            "os.mmap_anon 4KiB Prot(READ) MapFlags(PRIVATE) = 0x_ @0s",
            "os.munmap 0x_+4KiB (drop) @0s",
        ],
    );
}

#[test]
#[cfg_attr(miri, ignore = "real syscalls")]
fn descriptor_calls_journal_the_object_each_names() {
    let w = world_from("{}", "os-journal-descriptors").expect("world");
    let os = w.os();
    let fd = os.memfd_create(c"pinned", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).expect("memfd_create");
    os.add_seals(&fd, Seals::GROW).expect("add_seals");
    os.get_seals(&fd).expect("get_seals");
    let two = os.dup(&fd).expect("dup");
    os.fcntl_getfd(&two).expect("fcntl_getfd");
    os.kcmp_file(&fd, &two).expect("kcmp_file");
    drop(two);
    let three = os.dup_cloexec(&fd).expect("dup_cloexec");
    let net = w.net();
    let (a, b) = net.unix_seqpacket_pair().expect("unix_seqpacket_pair");
    net.send_fds(&a, &[&three], b"xy").expect("send_fds");
    let (_, got) = net.recv_fds_by(&b, &mut [0; 4], 1, Timestamp::MAX).expect("recv_fds_by").expect("a message");
    drop(got);
    three.leak();
    drop(fd);
    pinned(
        &os_lines(&w),
        &[
            "os.memfd_create pinned MemfdFlags(CLOEXEC | ALLOW_SEALING) @0s",
            "os.add_seals Seals(GROW) @0s",
            "os.get_seals @0s",
            "os.dup @0s",
            "os.fcntl_getfd @0s",
            "os.kcmp_file @0s",
            "os.dup_cloexec @0s",
            "net.unix_seqpacket_pair @0s",
            "net.send_fds 1 fd [/memfd:pinned (deleted)] len=2 @0s",
            "net.recv_fds 1 fd len=2 @0s",
            "os.leak fd /memfd:pinned (deleted) @0s",
        ],
    );
}

#[test]
#[cfg_attr(miri, ignore = "real syscalls")]
fn process_calls_journal_the_pid_and_the_model_s_answer() {
    let w = world_from("{}", "os-journal-process").expect("world");
    let os = w.os();
    let me = os.getpid();
    os.getppid();
    os.gettid();
    drop(os.pidfd_open(me).expect("pidfd_open"));
    w.signals().kill(me, Signal::from_raw(0)).expect("kill");
    os.prctl_set_memory_merge(false).expect("prctl");
    os.getrlimit(RlimitResource::Nofile).expect("getrlimit");
    os.setrlimit(RlimitResource::Nofile, Rlimit { soft: Some(64), hard: Some(64) }).expect("setrlimit");
    os.geteuid();
    let set = os.sched_getaffinity(None).expect("sched_getaffinity");
    os.sched_setaffinity(None, &set).expect("sched_setaffinity");
    os.sched_setscheduler(None, SchedPolicy::Other, 0).expect("sched_setscheduler");
    os.sched_getscheduler(None).expect("sched_getscheduler");
    os.setpriority(None, 1).expect("setpriority");
    w.random().fill(&mut [0; 8]).expect("fill");
    w.net().ethtool_drvinfo("ct-none0").expect_err("no such interface");
    let stack = os.mmap_anon(4 * PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("stack");
    // SAFETY: `stack` is this test's alone and outlives the helper, which `waitpid_wall` reaps
    // before it unmaps; `quit` touches nothing of the caller's.
    let pid = unsafe { os.clone_vm(quit, ptr::null_mut(), &stack, Default::default()) }.expect("clone_vm");
    os.waitpid_wall_by(pid, Timestamp::MAX).expect("waitpid_wall_by");
    drop(stack);
    let lines: Vec<String> = os_lines(&w)
        .into_iter()
        .filter(|l| !l.starts_with("os.sched_getaffinity") && !l.starts_with("os.sched_setaffinity"))
        .collect();
    pinned(
        &lines,
        &[
            "os.getpid 4100 @0s",
            "os.getppid 1 @0s",
            "os.gettid 524288 @0s",
            "os.pidfd_open 4100 @0s",
            "signals.kill 4100 Signal(0) @0s",
            "os.prctl_set_memory_merge false @0s",
            "os.getrlimit Nofile @0s",
            "os.setrlimit Nofile Rlimit { soft: Some(64), hard: Some(64) } @0s",
            "os.geteuid 0 @0s",
            "os.sched_setscheduler Other 0 @0s",
            "os.sched_getscheduler @0s",
            "os.setpriority 1 @0s",
            "random.fill 8 bytes @0s",
            "net.ethtool_drvinfo ct-none0 ENODEV @0s",
            "os.mmap_anon 16KiB Prot(READ | WRITE) MapFlags(PRIVATE) = 0x_ @0s",
            "os.clone_vm CloneVm(0x0) stack 0x_+16384 @0s",
            "os.waitpid_wall_by Pid(_) @0s",
            "os.munmap 0x_+16KiB (drop) @0s",
        ],
    );
}

#[test]
#[cfg_attr(miri, ignore = "real syscalls")]
fn a_fault_journals_the_call_as_its_answer_would() {
    let yaml = "faults: { os.dup: { fail: EMFILE, nth: 1 }, os.mprotect: { fail: ENOMEM, nth: 1 }, os.pidfd_open: { fail: EMFILE, nth: 1 }, os.munmap: { fail: ENOMEM, nth: 1 } }";
    let w = world_from(yaml, "os-journal-faults").expect("world");
    let os = w.os();
    let fd = os.memfd_create(c"faulted", MemfdFlags::CLOEXEC).expect("memfd_create");
    os.dup(&fd).expect_err("dup faulted");
    let m = os.mmap_anon(2 * PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("mmap_anon");
    os.mprotect(&m, 0..PAGE, Prot::READ).expect_err("mprotect faulted");
    let Err(HandBackError { value: m, .. }) = os.munmap(m, 0..PAGE) else { panic!("munmap faulted") };
    drop(fd);
    os.pidfd_open(os.getpid()).expect_err("pidfd_open faulted");
    drop(m);
    pinned(
        &os_lines(&w),
        &[
            "os.memfd_create faulted MemfdFlags(CLOEXEC) @0s",
            "os.dup  EMFILE @0s",
            "os.mmap_anon 8KiB Prot(READ | WRITE) MapFlags(PRIVATE) = 0x_ @0s",
            "os.mprotect 0x_+8KiB [0x0..0x1000] ENOMEM @0s",
            // A refused call that gives its argument back is journaled once: a
            // faulted `munmap`, `munmap_adjacent` or `mmap_fixed` too.
            "os.munmap 0x_+8KiB [0x0..0x1000] ENOMEM @0s",
            "os.getpid 4100 @0s",
            "os.pidfd_open 4100 EMFILE @0s",
            "os.munmap 0x_+8KiB (drop) @0s",
        ],
    );
}
