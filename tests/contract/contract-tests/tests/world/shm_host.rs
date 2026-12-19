//! A test world's host as `world.host` declares it, its huge page pools charged by the
//! shared regions made of them, and the test's reads and writes of a region.

use std::ptr;

use cleantest_contract::{SimWorld, isolated_test};
use worldports::{PageSize, ShmRegion, prelude::*};

use crate::support::{BuildError, caught, expect, world_from};

const MIB2: usize = 2 << 20;

/// A world built from its `world:` block, named by the test's number `n`.
fn world(yaml: &str, n: u32) -> Result<SimWorld, BuildError> {
    world_from(yaml, &format!("shm-host-{n}"))
}

/// A declared pool is the model's: its counters in `/proc/meminfo` and `w.pool`, a 2 MiB region
/// charges its pages while mapped and gives them back when unmapped, and a region larger than
/// the pool's free pages is the kernel's `ENOMEM`.
#[test]
#[cfg_attr(miri, ignore = "real mappings")]
fn a_huge_region_is_charged_to_its_declared_pool() {
    let w = world("host: { numa: [ { cpus: 0-3, hugepages: { 2MiB: { nr: 4 } } } ] }", 1).expect("a world");
    let pool = |w: &SimWorld| w.pool(MIB2).map(|p| (p.nr, p.free));
    expect(&pool(&w)).eq(Some((4, 4)));
    expect(&w.fs().read_to_string("/proc/meminfo").expect("meminfo")).contains_substring("HugePages_Total:       4");
    let r = w.shm().create("ring", 2 * MIB2, PageSize::Huge2M).expect("a 2-page region");
    // SAFETY: the region is 4 MiB, writable, held by this test alone; a touch charges its page.
    unsafe { r.as_ptr().write_bytes(1, 2 * MIB2) };
    expect(&pool(&w)).eq(Some((4, 2)));
    let more = w.shm().create("big", 3 * MIB2, PageSize::Huge2M).map(drop).map_err(|e| e.raw_os_error());
    expect(&more).eq(Err(Some(libc::ENOMEM)));
    // A huge region is shared by its descriptor only, as `memfd_create` makes one: no name to
    // unlink, and its pages go back when it unmaps.
    drop(r);
    expect(&pool(&w)).eq(Some((4, 4)));
    expect(&w.pool(1 << 30)).eq(None);
}

/// A region whose length is not a whole number of its huge pages is the kernel's `EINVAL`.
#[test]
#[cfg_attr(miri, ignore = "real mappings")]
fn an_unaligned_huge_region_is_einval() {
    let w = world("host: { numa: [ { hugepages: { 2MiB: { nr: 2 } } } ] }", 2).expect("a world");
    let r = w.shm().create("odd", MIB2 + 4096, PageSize::Huge2M).map(drop).map_err(|e| e.raw_os_error());
    expect(&r).eq(Err(Some(libc::EINVAL)));
}

/// The declared kernel, CPUs and THP mode are what the world's files and calls answer.
#[test]
fn the_declared_host_is_what_the_world_answers() {
    let w = world("host: { kernel: { version: 7.1.3 }, numa: [ { cpus: 0-7 } ], thp: { enabled: never } }", 3).expect("a world");
    expect(&w.os().uname().map(|u| u.release)).ok("7.1.3");
    expect(&w.fs().read_to_string("/sys/kernel/mm/transparent_hugepage/enabled").expect("thp")).contains_substring("[never]");
    expect(&w.fs().read_to_string("/sys/devices/system/cpu/online").expect("cpus")).eq("0-7\n");
}

/// A key the schema does not have, and one the model does not project yet, are refused naming
/// the key; a size that does not parse names its value.
#[test]
fn a_host_key_outside_the_schema_is_refused_naming_it() {
    let e = world("host: { kernal: {} }", 4).map(drop).expect_err("refused").to_string();
    expect(&e).contains_substring("kernal");
    let e = world("host: { irqs: {} }", 5).map(drop).expect_err("refused").to_string();
    expect(&e).contains_substring("world.host.irqs");
    let e = world("host: { numa: [ { hugepages: { 3MiB: { nr: 1 } } } ] }", 6).map(drop).expect_err("refused").to_string();
    expect(&e).contains_substring("world.host.numa[0].hugepages");
}

/// The test writes a word into a region and reads it back, as the SUT's own code sees it; isolated,
/// since a record of another shape is copied whole only while no other thread runs.
#[isolated_test]
#[cfg_attr(miri, ignore = "real mappings")]
fn the_test_reads_and_writes_a_region_at_an_offset() {
    let w = SimWorld::new();
    let r = w.shm().create("orders", 4096, PageSize::Base).expect("a region");
    w.shm().write_at("orders", 8, &0x1122_3344_5566_7788u64);
    let mut seen = [0u8; 8];
    // SAFETY: bytes 8..16 of a 4 KiB region; no other thread writes them.
    unsafe { ptr::copy_nonoverlapping(r.as_ptr().wrapping_add(8), seen.as_mut_ptr(), 8) };
    expect(&u64::from_ne_bytes(seen)).eq(0x1122_3344_5566_7788u64);
    // SAFETY: bytes 16..20 of the region, as above.
    unsafe { ptr::copy_nonoverlapping(7u32.to_ne_bytes().as_ptr(), r.as_ptr().wrapping_add(16), 4) };
    expect(&w.shm().read_at::<u32>("orders", 16)).eq(7u32);
    // A record of any other shape is copied whole while no other thread runs.
    w.shm().write_at("orders", 100, &[1u8, 2, 3]);
    expect(&w.shm().read_at::<[u8; 3]>("orders", 100)).eq([1u8, 2, 3]);
    caught(|| w.shm().write_at("orders", 4094, &0u64));
    let _ = w.take_declined();
    drop(r);
    w.shm().unlink("orders").expect("unlink");
}

/// The cgroup and its ancestors a consumer's discovery reads:
/// each limit at its own directory, and the effective cpuset narrowed down the tree.
#[test]
fn the_declared_cgroup_and_its_ancestors_are_read_at_their_paths() {
    let yaml = "host: { numa: [ { cpus: 0-15 } ], cgroup: { path: /test.slice/cleantest, memory: { max: 1GiB }, cpuset: 2-9, ancestors: { /test.slice: { memory: { max: 2GiB }, cpuset: 0-5 } } } }";
    let w = world(yaml, 7).expect("a world");
    let read = |p: &str| w.fs().read_to_string(p).unwrap_or_else(|e| format!("errno {}", e.raw_os_error().unwrap_or(-1)));
    expect(&read("/sys/fs/cgroup/test.slice/cleantest/memory.max")).eq("1073741824\n");
    expect(&read("/sys/fs/cgroup/test.slice/memory.max")).eq("2147483648\n");
    expect(&read("/sys/fs/cgroup/test.slice/cleantest/cpuset.cpus.effective")).eq("2-5\n");
    expect(&read("/proc/self/cgroup")).eq("0::/test.slice/cleantest\n");
}
