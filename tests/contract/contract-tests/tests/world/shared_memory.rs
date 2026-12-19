//! Device memory and semaphores behind a descriptor: what one library or process exports and
//! another opens. Two worlds stand for two libraries here, and a fork for two processes.

use std::{
    fs::File,
    io,
    os::fd::{AsFd as _, OwnedFd},
};

use cleantest_contract::{
    SimWorld,
    device::{MapOptions, SharedKind},
};

use crate::support::world_from;

const GPU: &str = "GPU-5e8f0d1c-0000-0000-0000-000000000001";

fn world(name: &str) -> SimWorld {
    world_from(&format!("host: {{ devices: [ {{ gpu: {{ model: L4, uuid: {GPU} }} }} ] }}"), name).expect("world")
}

fn vram() -> MapOptions {
    MapOptions::new().device_only().on(GPU)
}

#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn each_library_opens_the_one_memory_and_frees_its_own_hold() {
    let (one, other) = (world("shared-one"), world("shared-other"));
    let m = one.memories().map_with("vram", 8192, vram());
    let fd = one.memories().export_shared(&m).expect("exported");

    let says = other.memories().shared(fd.as_fd()).expect("a note");
    assert_eq!((says.kind, says.len, says.device.as_deref()), (SharedKind::Memory, 8192, Some(GPU)));
    let theirs = other.memories().import_shared("theirs", fd.as_fd(), vram()).expect("imported");
    assert_eq!(theirs.len(), 8192, "the note is no part of the memory");
    assert_ne!(theirs.address(), m.address(), "each has its own address");
    m.write_u64(8184, 7);
    assert_eq!(theirs.read_u64(8184), 7);
    assert_eq!(one.memories().import_shared("again", fd.as_fd(), vram()).expect("its own"), m, "the maker gets its own handle back");

    // Exported again by the one that imported it, it still says who made it.
    let again = other.memories().export_shared(&theirs).expect("exported again");
    assert_eq!(one.memories().shared(again.as_fd()).expect("a note"), says);

    m.retire();
    theirs.write_u64(0, 9);
    assert_eq!(theirs.read_u64(0), 9, "one library's free takes nothing from the other");
    let late = one.memories().import_shared("late", fd.as_fd(), vram()).expect("the descriptor keeps the bytes");
    assert_eq!(late.read_u64(0), 9);
    late.retire();
    theirs.retire();
}

#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn a_semaphore_is_signalled_by_one_and_taken_by_the_other() {
    let (one, other) = (world("semaphore-one"), world("semaphore-other"));
    let line = one.memories().new_semaphore("frames", SharedKind::Timeline);
    let fd = one.memories().export_semaphore(&line).expect("exported");
    let theirs = other.memories().import_semaphore("frames", fd.as_fd()).expect("imported");
    assert_eq!(theirs.kind(), SharedKind::Timeline);
    assert!(!theirs.take(2));
    assert!(line.signal(2));
    assert!(theirs.take(2) && theirs.take(1), "a timeline is passed by any number of waits");
    assert!(!theirs.signal(2), "a value it has reached changes nothing");

    let gate = one.memories().new_semaphore("gate", SharedKind::Binary);
    let fd = one.memories().export_semaphore(&gate).expect("exported");
    let taker = other.memories().import_semaphore("gate", fd.as_fd()).expect("imported");
    assert!(gate.signal(0));
    assert!(!gate.signal(0), "already signalled");
    assert!(taker.take(0));
    assert!(!gate.take(0), "one wait takes it");
    for s in [&line, &theirs, &gate, &taker] {
        s.retire();
    }
}

#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn a_descriptor_of_something_else_is_refused() {
    let w = world("shared-refused");
    let kind = |e: io::Error| e.kind();
    let m = w.memories().map_with("vram", 4096, vram());
    let memory = w.memories().export_shared(&m).expect("exported");
    let gate = w.memories().new_semaphore("gate", SharedKind::Binary);
    let semaphore = w.memories().export_semaphore(&gate).expect("exported");
    let other: OwnedFd = File::open("/dev/null").expect("a file").into();
    for fd in [&semaphore, &other] {
        let refused = w.memories().import_shared("x", fd.as_fd(), vram()).map_err(kind);
        assert_eq!(refused.expect_err("no memory"), io::ErrorKind::InvalidInput);
    }
    for fd in [&memory, &other] {
        let refused = w.memories().import_semaphore("x", fd.as_fd()).map_err(kind);
        assert_eq!(refused.expect_err("no semaphore"), io::ErrorKind::InvalidInput);
    }
    m.retire();
    gate.retire();
}

/// The child opens both by the descriptors it inherits, and the parent, which had let go of its
/// handles for the fork, opens them again and sees what the child did.
#[test]
#[cfg_attr(miri, ignore = "real processes")]
fn a_child_process_writes_the_memory_and_signals_the_semaphore() {
    let w = world_from("{}", "shared-fork").expect("world");
    let m = w.memories().map_device_only("vram", 4096);
    let memory = w.memories().export_shared(&m).expect("exported");
    let done = w.memories().new_semaphore("done", SharedKind::Timeline);
    let semaphore = w.memories().export_semaphore(&done).expect("exported");
    m.retire();
    done.retire();
    let child = w.fork_with(|w| {
        let m = w.memories().import_shared("vram", memory.as_fd(), MapOptions::new().device_only()).expect("imported");
        let done = w.memories().import_semaphore("done", semaphore.as_fd()).expect("imported");
        m.write_u64(16, 0x5eed);
        let code = i32::from(!done.signal(1));
        m.retire();
        done.retire();
        code
    });
    assert_eq!(child.value().as_i64(), Some(0), "the child signalled it");
    let done = w.memories().import_semaphore("done", semaphore.as_fd()).expect("imported");
    let m = w.memories().import_shared("vram", memory.as_fd(), MapOptions::new().device_only()).expect("imported");
    assert!(done.take(1));
    assert_eq!(m.read_u64(16), 0x5eed);
    m.retire();
    done.retire();
}
