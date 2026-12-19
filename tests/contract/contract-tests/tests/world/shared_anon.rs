//! A shared anonymous mapping, dual: Linux makes it a shmem object, which
//! `/proc/self/maps` names with its inode. The test world's record carries that object's key,
//! which `a_shared_anonymous_mappings_record_carries_its_objects_key` guards; `cross_fork_wait`
//! pins Linux's behaviour (the parent's wake ends a forked child's wait on a word in it), which
//! the test world's futex, the kernel's own, gives whatever the record says.

use std::{fs, sync::atomic::AtomicU32, thread, time::Duration};

use cleantest_contract::{MappingBacking, SimWorld, isolated_test};
use worldports::{MapFlags, Mapping as _, Os, Prot, Timestamp, WaitEnd, World, prelude::*};
use worldports_host::Host;

use crate::support::{RealDescriptors, expect};

const PAGE: usize = 4096;

/// How many times the parent wakes before it gives up: a wake counts only while the child is
/// inside its wait, which it re-enters at least every millisecond.
const TRIES: u32 = 10_000;

/// A shared anonymous mapping is a shmem object: `/proc/self/maps` shows it shared, with an
/// inode, named `/dev/zero (deleted)`.
///
/// Doors: `os.mmap_anon`, `fs.read_to_string`.
fn shared_anon_maps<W: RealDescriptors>(w: &W) -> Vec<String> {
    let m = w.os().mmap_anon(PAGE, Prot::READ_WRITE, MapFlags::SHARED).expect("mmap_anon");
    let maps = w.fs().read_to_string("/proc/self/maps").expect("maps");
    let head = format!("{:08x}-", m.as_ptr().addr());
    let line = maps.lines().find(|l| l.starts_with(&head)).unwrap_or_default();
    let fields: Vec<&str> = line.split_whitespace().collect();
    vec![
        format!("perms {:?}", fields.get(1)),
        format!("an inode {}", fields.get(4).is_some_and(|i| *i != "0")),
        format!("name {:?}", fields.get(5..).map(|n| n.join(" "))),
    ]
}

/// What every world answers to [`shared_anon_maps`].
const SHARED_ANON_MAPS: &[&str] = &["perms Some(\"rw-s\")", "an inode true", "name Some(\"/dev/zero (deleted)\")"];

#[test]
#[cfg_attr(miri, ignore = "real mappings")]
fn shared_anon_maps_on_host() {
    expect(&shared_anon_maps(&Host)).eq(SHARED_ANON_MAPS);
}

#[test]
#[cfg_attr(miri, ignore = "real mappings")]
fn shared_anon_maps_on_sim() {
    expect(&shared_anon_maps(&SimWorld::new())).eq(SHARED_ANON_MAPS);
}

/// The test world's record of a shared anonymous mapping carries its object's `(st_dev, st_ino)`,
/// the key of a futex word in it: the inode the kernel's own `/proc/self/maps` shows.
/// This is the case that guards the record.
#[test]
#[cfg_attr(miri, ignore = "real mappings")]
fn a_shared_anonymous_mappings_record_carries_its_objects_key() {
    let w = SimWorld::new();
    let m = w.os().mmap_anon(PAGE, Prot::READ_WRITE, MapFlags::SHARED).expect("mmap_anon");
    let at = m.as_ptr().addr();
    let record = w.mappings().into_iter().find(|r| r.addr == at).expect("the mapping is recorded");
    let MappingBacking::File { ino, .. } = record.backing else {
        panic!("not recorded as a shmem object: {:?}", record.backing)
    };
    let real = fs::read_to_string("/proc/self/maps").expect("the kernel's maps");
    let line = real.lines().find(|l| l.starts_with(&format!("{at:08x}-"))).unwrap_or_default();
    expect(&line.split_whitespace().nth(4)).eq(Some(ino.to_string().as_str()));
}

/// A shared anonymous mapping placed below `0x1000_0000`, where `/proc/self/maps` pads the start
/// to eight hex digits: Linux makes it, so the test world, which keys it from that line, does too.
///
/// Doors: `os.mmap_anon`.
fn shared_anon_at_a_low_address<W: World>(w: &W, at: usize) -> Vec<String> {
    let m = w.os().mmap_anon_at(at, PAGE, Prot::READ_WRITE, MapFlags::SHARED);
    vec![format!("made at the hint {}", m.as_ref().is_ok_and(|m| m.as_ptr().addr() == at))]
}

/// What every world answers to [`shared_anon_at_a_low_address`].
const SHARED_ANON_LOW: &[&str] = &["made at the hint true"];

#[test]
#[cfg_attr(miri, ignore = "real mappings")]
fn shared_anon_at_a_low_address_on_host() {
    expect(&shared_anon_at_a_low_address(&Host, 0x0100_0000)).eq(SHARED_ANON_LOW);
}

#[test]
#[cfg_attr(miri, ignore = "real mappings")]
fn shared_anon_at_a_low_address_on_sim() {
    expect(&shared_anon_at_a_low_address(&SimWorld::new(), 0x0200_0000)).eq(SHARED_ANON_LOW);
}

/// A child forked after the mapping waits on a word in it; the parent wakes the word until a wake
/// reaches a waiter. Only a wake keyed as the waiter's wait counts one, so a count of 1 shows both
/// processes key the word alike: Linux's behaviour, pinned on both worlds. It is not the guard of
/// the record's key (the record case above is): the test world's futex is the kernel's, which
/// keys the word itself. `forker` forks; `wait` is the child's wait, on its own world.
///
/// Doors: `os.mmap_anon`, `os.futex_wait_by`, `os.futex_wake`.
fn cross_fork_wait<W: World>(w: &W, forker: &SimWorld, wait: impl Fn(&SimWorld, &AtomicU32) -> Option<WaitEnd>) -> Vec<String> {
    let m = w.os().mmap_anon(PAGE, Prot::READ_WRITE, MapFlags::SHARED).expect("mmap_anon");
    #[expect(clippy::cast_ptr_alignment, reason = "a mapping's run starts on a page boundary")]
    // SAFETY: the run is a page, page-aligned and zeroed, so its first four bytes are a valid
    // `AtomicU32`; it is touched only atomically, here and in the forked child, until it unmaps.
    let word = unsafe { &*m.as_ptr().cast::<AtomicU32>() };
    let child = forker.fork_with(|cw| match wait(&cw, word) {
        Some(WaitEnd::Woken) => 0,
        Some(WaitEnd::Changed) => 1,
        _ => 2,
    });
    let mut woken = 0;
    for _ in 0..TRIES {
        woken = w.os().futex_wake(word, 1);
        if woken > 0 {
            break;
        }
        thread::sleep(Duration::from_millis(1));
    }
    vec![
        format!("the parent's wake reached a waiter {}", woken == 1),
        format!("the child's wait ended woken {}", child.value().as_i64() == Some(0)),
    ]
}

/// What every world answers to [`cross_fork_wait`].
const CROSS_FORK_WAIT: &[&str] = &["the parent's wake reached a waiter true", "the child's wait ended woken true"];

#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn cross_fork_wait_on_host() {
    let got = cross_fork_wait(&Host, &SimWorld::new(), |_cw, word| Host.os().futex_wait_by(word, 0, Timestamp::MAX));
    expect(&got).eq(CROSS_FORK_WAIT);
}

#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn cross_fork_wait_on_sim() {
    let w = SimWorld::new();
    let got = cross_fork_wait(&w, &w, |cw, word| cw.os().futex_wait_by(word, 0, Timestamp::MAX));
    expect(&got).eq(CROSS_FORK_WAIT);
}
