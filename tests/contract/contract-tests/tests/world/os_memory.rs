//! The conformance suite's memory doors, dual: each case is one generic check, run as one
//! test on `Host` (`_on_host`) and one on a test world (`_on_sim`), and states the answers every
//! world must give. A modelled answer that rightly differs from this host's (the model's machine
//! is the default one, not this one) is stated by its property, never its value. A case that runs on one
//! world only says why.

use std::{
    io,
    os::fd::{AsFd, AsRawFd, BorrowedFd},
    panic::{AssertUnwindSafe, catch_unwind},
};

use cleantest_contract::{SimWorld, isolated_test};
use worldports::{
    Advice, AsDescriptor, DiscardAdvice, HandBackError, Leak, MapFlags, Mapping, MbindFlags, MemPolicy, MemfdFlags, MlockAllFlags, MoveFlags, MsyncFlags, NodeMask, ProcessAdvice, Prot, Seals, World,
    prelude::*,
};
use worldports_host::Host;

use crate::support::{RealDescriptors, expect, expect_host_answers, shape, world_from};

const PAGE: usize = 4096;

/// Maps, writes, protects, advises, syncs and unmaps a private and a shared run.
///
/// Doors: `os.mmap_anon`, `os.mprotect`, `os.madvise`, `os.madvise_populate`, `os.madvise_hugepage`, `os.mincore`, `os.msync`, `os.munmap`, `os.munmap_adjacent`.
fn mappings<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let mut out = vec![];
    let m = os.mmap_anon(4 * PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("mmap_anon");
    // SAFETY: the run is 4 pages, readable and writable, and this test holds it alone.
    unsafe { m.as_ptr().write_bytes(7, 4 * PAGE) };
    out.push(format!("len {}", m.len()));
    out.push(format!("mprotect {}", shape(&os.mprotect(&m, 0..PAGE, Prot::READ))));
    out.push(format!("mprotect outside {}", shape(&os.mprotect(&m, 0..8 * PAGE, Prot::READ))));
    out.push(format!("madvise {}", shape(&os.madvise(&m, PAGE..2 * PAGE, Advice::WillNeed))));
    out.push(format!("populate {}", shape(&os.madvise_populate(&m, 2 * PAGE..3 * PAGE, true))));
    out.push(format!("hugepage {}", shape(&os.madvise_hugepage(&m, 0..4 * PAGE, false))));
    let mut vec = [0u8; 4];
    out.push(format!("mincore {}", shape(&os.mincore(&m, 0..4 * PAGE, &mut vec))));
    out.push(format!("resident {}", vec[2] & 1));
    out.push(format!("msync {}", shape(&os.msync(&m, 0..PAGE, MsyncFlags::ASYNC))));
    match os.munmap(m, PAGE..2 * PAGE) {
        Ok(u) => {
            out.push(format!("head {:?} tail {:?}", u.head.as_ref().map(Mapping::len), u.tail.as_ref().map(Mapping::len)));
            match (u.head, u.tail) {
                (Some(h), Some(t)) => {
                    let gap = os.munmap_adjacent(vec![h, t]);
                    out.push(format!(
                        "adjacent across a hole {}",
                        gap.as_ref().map_or_else(|h| format!("errno {}", h.error.raw_os_error().unwrap_or(-1)), |()| "ok".to_owned())
                    ));
                }
                _ => out.push("no halves".to_owned()),
            }
        }
        Err(HandBackError { error: e, .. }) => out.push(format!("munmap {e}")),
    }
    out
}

/// What every world answers to [`mappings`].
const MAPPINGS: &[&str] = &[
    "len 16384",
    "mprotect ok",
    "mprotect outside errno 22",
    "madvise ok",
    "populate ok",
    "hugepage ok",
    "mincore ok",
    "resident 1",
    "msync ok",
    "head Some(4096) tail Some(8192)",
    "adjacent across a hole errno 22",
];

#[test]
#[cfg_attr(miri, ignore = "Miri does not support calls to mmap/mprotect with protections other than PROT_READ|PROT_WRITE")]
fn mappings_on_host() {
    expect(&mappings(&Host)).eq(MAPPINGS);
}

#[test]
#[cfg_attr(miri, ignore = "Miri does not support calls to mmap/mprotect with protections other than PROT_READ|PROT_WRITE")]
fn mappings_on_sim() {
    expect(&mappings(&SimWorld::new())).eq(MAPPINGS);
}

/// A file mapped shared, written through the mapping, synced, read back through the file; a run
/// mapped `MAP_FIXED` into a reservation the caller owns.
///
/// Doors: `os.memfd_create`, `os.mmap_file`, `os.msync`, `os.add_seals`, `os.get_seals`, `os.mmap_fixed`.
fn files<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let mut out = vec![];
    let fd = os.memfd_create(c"conformance", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).expect("memfd_create");
    truncate(fd.as_fd(), 2 * PAGE as u64);
    let m = os.mmap_file(&fd, 0, 2 * PAGE, Prot::READ_WRITE, MapFlags::SHARED).expect("mmap_file");
    // SAFETY: the mapping is 2 pages, writable, held by this test alone.
    unsafe { m.as_ptr().write(0x5a) };
    out.push(format!("msync {}", shape(&os.msync(&m, 0..PAGE, MsyncFlags::SYNC))));
    let mut b = [0u8; 1];
    // SAFETY: a plain pread of one byte into a local buffer, on a descriptor this test owns.
    let n = unsafe { libc::pread(fd.as_fd().as_raw_fd(), b.as_mut_ptr().cast(), 1, 0) };
    out.push(format!("read back {n} {:#x}", b[0]));
    out.push(format!("seal {}", shape(&os.add_seals(&fd, Seals::SHRINK | Seals::GROW))));
    out.push(format!("seals {:?}", os.get_seals(&fd).map(|s| s.contains(Seals::GROW))));
    let reservation = os.mmap_anon(4 * PAGE, Prot::NONE, MapFlags::PRIVATE).expect("a reservation");
    match os.mmap_fixed(reservation, PAGE..3 * PAGE, &fd, 0, Prot::READ, MapFlags::SHARED) {
        Ok(r) => {
            let at = r.as_ptr().wrapping_add(PAGE);
            // SAFETY: page 1 of the reservation now maps page 0 of the file, readable.
            let byte = unsafe { at.read() };
            out.push(format!("fixed reads {byte:#x}"));
        }
        Err(HandBackError { error: e, .. }) => out.push(format!("mmap_fixed {e}")),
    }
    drop(m);
    drop(fd);
    out
}

/// What every world answers to [`files`].
const FILES: &[&str] = &["msync ok", "read back 1 0x5a", "seal ok", "seals Ok(true)", "fixed reads 0x5a"];

/// `ftruncate` through libc: the suite sizes the file outside the doors under test.
fn truncate(fd: BorrowedFd<'_>, len: u64) {
    // SAFETY: a plain ftruncate on a descriptor this test owns.
    let r = unsafe { libc::ftruncate(fd.as_raw_fd(), i64::try_from(len).expect("small")) };
    assert_eq!(r, 0, "ftruncate");
}

#[test]
#[cfg_attr(miri, ignore = "`memfd_create` is a foreign call Miri cannot make")]
fn files_on_host() {
    expect(&files(&Host)).eq(FILES);
}

#[test]
#[cfg_attr(miri, ignore = "`memfd_create` is a foreign call Miri cannot make")]
fn files_on_sim() {
    expect(&files(&SimWorld::new())).eq(FILES);
}

/// Locking and NUMA policy: answers this host and the model's default machine (one node, an
/// 8 MiB `RLIMIT_MEMLOCK`) both give for a small run.
///
/// In a process of its own: `mlockall(FUTURE)` locks every mapping the process makes until
/// `munlockall`, and a locked run refuses a guard region (`EINVAL`), so a test beside it in one
/// process (`cargo test`'s threads) would read the lock as its own answer.
///
/// Doors: `os.mlock`, `os.mlock2`, `os.munlock`, `os.mlockall`, `os.munlockall`, `os.mbind`, `os.set_mempolicy`, `os.get_mempolicy`, `os.move_pages`.
fn policy<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let mut out = vec![];
    let m = os.mmap_anon(2 * PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("mmap_anon");
    out.push(format!("mlock {}", shape(&os.mlock(&m, 0..PAGE))));
    out.push(format!("mlock2 {}", shape(&os.mlock2(&m, PAGE..2 * PAGE, true))));
    out.push(format!("munlock {}", shape(&os.munlock(&m, 0..2 * PAGE))));
    out.push(format!("mlockall future {}", shape(&os.mlockall(MlockAllFlags::FUTURE | MlockAllFlags::ONFAULT))));
    out.push(format!("munlockall {}", shape(&os.munlockall())));
    out.push(format!(
        "mbind default {}",
        shape(&os.mbind(&m, 0..PAGE, MemPolicy::Default, &NodeMask::default(), MbindFlags::empty()))
    ));
    out.push(format!("mbind node 0 {}", shape(&os.mbind(&m, 0..PAGE, MemPolicy::Bind, &NodeMask::of([0]), MbindFlags::empty()))));
    out.push(format!("mbind node 900 {}", shape(&os.mbind(&m, 0..PAGE, MemPolicy::Bind, &NodeMask::of([900]), MbindFlags::empty()))));
    out.push(format!("set_mempolicy {}", shape(&os.set_mempolicy(MemPolicy::Local, Default::default(), &NodeMask::default()))));
    out.push(format!("get_mempolicy {:?}", os.get_mempolicy().map(|p| p.policy)));
    out.push(format!(
        "set_mempolicy default {}",
        shape(&os.set_mempolicy(MemPolicy::Default, Default::default(), &NodeMask::default()))
    ));
    // SAFETY: the run is writable; a touch makes page 0 resident, so it has a node.
    unsafe { m.as_ptr().write(1) };
    let mut status = [-1i32; 1];
    let r = os.move_pages(None, &[m.as_ptr().addr()], None, &mut status, MoveFlags::empty());
    out.push(format!("move_pages {} on a node {}", shape(&r), status[0] >= 0));
    out
}

/// What every world answers to [`policy`].
const POLICY: &[&str] = &[
    "mlock ok",
    "mlock2 ok",
    "munlock ok",
    "mlockall future ok",
    "munlockall ok",
    "mbind default ok",
    "mbind node 0 ok",
    "mbind node 900 errno 22",
    "set_mempolicy ok",
    "get_mempolicy Ok(Local)",
    "set_mempolicy default ok",
    "move_pages ok on a node true",
];

#[isolated_test]
#[cfg_attr(miri, ignore = "real mappings and NUMA calls")]
fn policy_on_host() {
    expect(&policy(&Host)).eq(POLICY);
}

#[isolated_test]
#[cfg_attr(miri, ignore = "real mappings and NUMA calls")]
fn policy_on_sim() {
    expect(&policy(&SimWorld::new())).eq(POLICY);
}

/// The newer memory doors: a guard region, a sealed run, an advice on the process's own pages,
/// a collapse request, a secret memory file. A test world's model fixes every answer, and on
/// `Host` each answer is this machine's, asked of the kernel apart from the door under test:
///
/// - **The collapse** answers by the 2 MiB boundaries its range holds. Linux collapses the whole
///   huge pages inside the range, from the first boundary at or after its start to the last at
///   or before its end, and answers `EINVAL` only when there is no boundary in it: a few pages
///   inside one huge page. A range holding a boundary but no whole huge page answers 0, written
///   or not (a whole huge page never written answers `EINVAL`, which the model does not track,
///   so the case never asks it). So the case asks three ranges of a 4 MiB run, which holds two
///   boundaries: 16 KiB just past the first, 16 KiB from it (written first), and 16 KiB ending at
///   the second. On `Host` the one from a boundary may allocate a huge page, so memory pressure
///   may answer `EAGAIN` or `ENOMEM` instead, and a process with THP disabled
///   (`PR_SET_THP_DISABLE`, which [`thp_disabled`] reads) answers `EINVAL` to all three.
/// - **`memfd_secret`** is `ENOSYS` when the kernel is built without `CONFIG_SECRETMEM` or boots
///   with `secretmem.enable=0`, which [`secret_memory`] asks the kernel directly. On such a host
///   the door's success path is not exercised, though the doors lane counts the door covered.
///
/// Doors: `os.madvise_guard_install`, `os.madvise_collapse`, `os.process_madvise`, `os.mseal`, `os.memfd_secret`, `os.pidfd_open`.
fn newer<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let mut out = vec![];
    let m = os.mmap_anon(4 * PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("mmap_anon");
    out.push(format!("guard {}", shape(&os.madvise_guard_install(&m, 3 * PAGE..4 * PAGE))));
    let run = os.mmap_anon(2 * HUGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("mmap_anon");
    let boundary = run.as_ptr().addr().next_multiple_of(HUGE) - run.as_ptr().addr();
    let inside = boundary + PAGE..boundary + 5 * PAGE;
    out.push(format!("collapse inside a huge page {}", shape(&os.madvise_collapse(&run, inside))));
    let at = run.as_ptr().wrapping_add(boundary);
    // SAFETY: the 4 pages from the boundary lie in the 4 MiB run, which is readable and
    // writable, and this test holds it alone.
    unsafe { at.write_bytes(7, 4 * PAGE) };
    out.push(format!("collapse from a boundary {}", shape(&os.madvise_collapse(&run, boundary..boundary + 4 * PAGE))));
    let next = boundary + HUGE;
    out.push(format!("collapse ending at a boundary {}", shape(&os.madvise_collapse(&run, next - 4 * PAGE..next))));
    let pidfd = os.pidfd_open(os.getpid()).expect("pidfd_open");
    let r = os.process_madvise(&pidfd, &[(m.as_ptr().addr(), PAGE)], ProcessAdvice::Cold);
    out.push(format!("process_madvise {r:?}"));
    let sealed = os.mmap_anon(PAGE, Prot::READ, MapFlags::PRIVATE).expect("mmap_anon");
    out.push(format!("mseal {}", shape(&os.mseal(&sealed, 0..PAGE))));
    out.push(format!("mprotect sealed {}", shape(&os.mprotect(&sealed, 0..PAGE, Prot::READ_WRITE))));
    // A sealed run cannot be unmapped: kept for the process on purpose.
    sealed.leak();
    out.push(format!("secret {}", shape(&os.memfd_secret())));
    out
}

/// What every world answers to [`newer`].
const NEWER: &[&str] = &[
    "guard ok",
    "collapse inside a huge page errno 22",
    "collapse from a boundary ok",
    "collapse ending at a boundary ok",
    "process_madvise Ok(4096)",
    "mseal ok",
    "mprotect sealed errno 1",
    "secret ok",
];

/// Whether THP is disabled for this process (`PR_GET_THP_DISABLE`), asked directly.
fn thp_disabled() -> bool {
    // SAFETY: `PR_GET_THP_DISABLE` takes no pointer and changes nothing.
    unsafe { libc::prctl(libc::PR_GET_THP_DISABLE, 0, 0, 0, 0) == 1 }
}

/// `newer`'s `secret` line as this kernel answers `memfd_secret`, asked directly, not through the
/// door under test.
fn secret_memory() -> String {
    // SAFETY: `memfd_secret(0)` takes no pointer; a descriptor it returns is this function's.
    let fd = unsafe { libc::syscall(libc::SYS_memfd_secret, 0) };
    if fd < 0 {
        return format!("secret errno {}", io::Error::last_os_error().raw_os_error().unwrap_or(-1));
    }
    let fd = i32::try_from(fd).expect("a descriptor fits an int");
    // SAFETY: `fd` is a descriptor the call above opened, closed once here.
    unsafe { libc::close(fd) };
    "secret ok".to_owned()
}

#[test]
#[cfg_attr(miri, ignore = "real mappings and process calls")]
fn newer_on_host() {
    let secret = secret_memory();
    let disabled = thp_disabled();
    let from = if disabled { "collapse from a boundary errno 22" } else { "collapse from a boundary ok" };
    let ending = if disabled { "collapse ending at a boundary errno 22" } else { "collapse ending at a boundary ok" };
    let want: Vec<&str> = NEWER
        .iter()
        .map(|l| match l {
            l if l.starts_with("secret ") => secret.as_str(),
            l if l.starts_with("collapse from") => from,
            l if l.starts_with("collapse ending") => ending,
            l => l,
        })
        .collect();
    let pressure: &[&str] = &["collapse from a boundary errno 11", "collapse from a boundary errno 12"];
    expect_host_answers(&newer(&Host), &want, &[("collapse from a boundary ok", pressure)]);
}

#[test]
#[cfg_attr(miri, ignore = "real mappings and process calls")]
fn newer_on_sim() {
    expect(&newer(&SimWorld::new())).eq(NEWER);
}

/// The discarding advice on the caller's own pages: a written page reads zeroes after
/// `DontNeed`, a page with `Cold` keeps its bytes, and too many ranges are `EINVAL`.
///
/// Isolated: a sibling thread's mapping could merge with the run and change what the advice
/// covers.
///
/// Doors: `os.process_madvise`, `os.process_madvise_discard`.
fn discard<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let m = os.mmap_anon(2 * PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("mmap_anon");
    let p = m.as_ptr();
    // SAFETY: the run is 2 pages, readable and writable, and this test reaches it only through `p`.
    unsafe { p.write_bytes(0xAB, 2 * PAGE) };
    let pidfd = os.pidfd_open(os.getpid()).expect("pidfd_open");
    let cold = os.process_madvise(&pidfd, &[(p.addr() + PAGE, PAGE)], ProcessAdvice::Cold);
    // SAFETY: the first page of `m`, reached only through `p`; no Rust reference points into it.
    let dropped = unsafe { os.process_madvise_discard(&pidfd, &[(p.addr(), PAGE)], DiscardAdvice::DontNeed) };
    let too_many = vec![(p.addr(), PAGE); 1025];
    // SAFETY: every range is the first page of `m`, as above.
    let refused = unsafe { os.process_madvise_discard(&pidfd, &too_many, DiscardAdvice::DontNeed) };
    // SAFETY: the first page of `m` is mapped and readable; nothing else writes it now.
    let first = unsafe { p.read() };
    let q = p.wrapping_add(PAGE);
    // SAFETY: the second page of `m`, mapped and readable; nothing else writes it now.
    let second = unsafe { q.read() };
    vec![
        format!("cold {cold:?}"),
        format!("dontneed {dropped:?}"),
        format!("past IOV_MAX {}", shape(&refused)),
        format!("dropped page reads {first:#x}, cold page reads {second:#x}"),
    ]
}

/// What every world answers to [`discard`].
const DISCARD: &[&str] = &["cold Ok(4096)", "dontneed Ok(4096)", "past IOV_MAX errno 22", "dropped page reads 0x0, cold page reads 0xab"];

#[isolated_test]
#[cfg_attr(miri, ignore = "real mappings and process calls")]
fn discard_on_host() {
    expect(&discard(&Host)).eq(DISCARD);
}

#[isolated_test]
#[cfg_attr(miri, ignore = "real mappings and process calls")]
fn discard_on_sim() {
    expect(&discard(&SimWorld::new())).eq(DISCARD);
}

/// The kernel's sentinel for the calling process (`PIDFD_SELF_PROCESS`, -10001), which a SUT
/// names as its own constant and the world passes to the kernel as given.
// SAFETY: the kernel reads -10001 as the calling process wherever a pidfd is taken; it is never
// a descriptor number, so nothing closes or reuses it, and it is not -1.
const PIDFD_SELF_PROCESS: BorrowedFd<'static> = unsafe { BorrowedFd::borrow_raw(-10001) };

/// Advice through the sentinel, as a memory library releases a block: one `Cold` range and one
/// `DontNeedLocked` range, with no pidfd opened.
///
/// Isolated: a sibling thread's mapping could merge with the run and change what the advice
/// covers.
///
/// Doors: `os.process_madvise`, `os.process_madvise_discard`.
fn self_sentinel<W: RealDescriptors>(w: &W) -> Vec<String>
where
    for<'a> BorrowedFd<'a>: AsDescriptor<W::Os>,
{
    let os = w.os();
    let m = os.mmap_anon(2 * PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("mmap_anon");
    let p = m.as_ptr();
    // SAFETY: the run is 2 pages, readable and writable, and this test reaches it only through `p`.
    unsafe { p.write_bytes(0xCD, 2 * PAGE) };
    let cold = os.process_madvise(&PIDFD_SELF_PROCESS, &[(p.addr() + PAGE, PAGE)], ProcessAdvice::Cold);
    // SAFETY: the first page of `m`, reached only through `p`; no Rust reference points into it.
    let dropped = unsafe { os.process_madvise_discard(&PIDFD_SELF_PROCESS, &[(p.addr(), PAGE)], DiscardAdvice::DontNeedLocked) };
    // SAFETY: the first page of `m` is mapped and readable; nothing else writes it now.
    let first = unsafe { p.read() };
    vec![format!("cold {cold:?}"), format!("dontneed locked {dropped:?}"), format!("dropped page reads {first:#x}")]
}

/// What every world answers to [`self_sentinel`].
const SELF_SENTINEL: &[&str] = &["cold Ok(4096)", "dontneed locked Ok(4096)", "dropped page reads 0x0"];

#[isolated_test]
#[cfg_attr(miri, ignore = "real mappings and process calls")]
fn self_sentinel_on_host() {
    expect(&self_sentinel(&Host)).eq(SELF_SENTINEL);
}

#[isolated_test]
#[cfg_attr(miri, ignore = "real mappings and process calls")]
fn self_sentinel_on_sim() {
    expect(&self_sentinel(&SimWorld::new())).eq(SELF_SENTINEL);
}

/// A page scan of a run with its first and third pages written: the regions, their categories
/// and the walk's end, as the kernel reports them in both worlds (each scans its own pages).
///
/// Doors: `os.pagemap_scan`.
fn scan<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let m = os.mmap_anon(4 * PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("mmap_anon");
    let third = m.as_ptr().wrapping_add(2 * PAGE);
    // SAFETY: page 0 of the 4-page run, readable and writable, reached only through `as_ptr`.
    unsafe { m.as_ptr().write(1) };
    // SAFETY: page 2 of the run, as page 0.
    unsafe { third.write(1) };
    let all = os.pagemap_scan(&m, 0..4 * PAGE, &Default::default()).expect("pagemap_scan");
    let mut out: Vec<String> = all.regions.iter().map(|r| format!("{:?} {:#x}", r.range, r.categories.bits())).collect();
    out.push(format!("walk end {:#x}", all.walk_end));
    out.push(format!("unaligned {}", shape(&os.pagemap_scan(&m, 1..PAGE, &Default::default()))));
    out.push(format!("past the run {}", shape(&os.pagemap_scan(&m, 0..5 * PAGE, &Default::default()))));
    out
}

/// What every world answers to [`scan`].
const SCAN: &[&str] = &[
    "0..4096 0x8a",
    "4096..8192 0x82",
    "8192..12288 0x8a",
    "12288..16384 0x82",
    "walk end 0x4000",
    "unaligned errno 22",
    "past the run errno 22",
];

#[test]
#[cfg_attr(miri, ignore = "real mappings and page tables")]
fn scan_on_host() {
    expect(&scan(&Host)).eq(SCAN);
}

#[test]
#[cfg_attr(miri, ignore = "real mappings and page tables")]
fn scan_on_sim() {
    expect(&scan(&SimWorld::new())).eq(SCAN);
}

/// A page scan of addresses no world mapping owns (a driver's allocation, made here outside the
/// world under test): its first and third pages written, the regions as addresses.
///
/// Doors: `os.pagemap_scan_addresses`.
fn scan_addresses<W: RealDescriptors>(w: &W) -> Vec<String> {
    let outside = Host.os().mmap_anon(4 * PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("the driver's allocation");
    let start = outside.as_ptr().addr();
    // SAFETY: page 0 of the 4-page run, readable and writable, reached only through `as_ptr`.
    unsafe { outside.as_ptr().write(1) };
    // SAFETY: page 2 of the run, as page 0.
    unsafe { outside.as_ptr().wrapping_add(2 * PAGE).write(1) };
    let os = w.os();
    let all = os.pagemap_scan_addresses(start..start + 4 * PAGE, &Default::default()).expect("pagemap_scan_addresses");
    let mut out: Vec<String> = all
        .regions
        .iter()
        .map(|r| format!("{:?} {:#x}", (r.range.start - start)..(r.range.end - start), r.categories.bits()))
        .collect();
    out.push(format!("walk end {:#x}", all.walk_end - start));
    out.push(format!("unaligned {}", shape(&os.pagemap_scan_addresses(start + 1..start + PAGE, &Default::default()))));
    out
}

/// What every world answers to [`scan_addresses`].
const SCAN_ADDRESSES: &[&str] = &["0..4096 0x8a", "4096..8192 0x82", "8192..12288 0x8a", "12288..16384 0x82", "walk end 0x4000", "unaligned errno 22"];

#[test]
#[cfg_attr(miri, ignore = "real mappings and page tables")]
fn scan_addresses_on_host() {
    expect(&scan_addresses(&Host)).eq(SCAN_ADDRESSES);
}

#[test]
#[cfg_attr(miri, ignore = "real mappings and page tables")]
fn scan_addresses_on_sim() {
    expect(&scan_addresses(&SimWorld::new())).eq(SCAN_ADDRESSES);
}

/// A test world declines an address scan over one of its own mappings, naming the door that
/// answers it.
///
/// `SimWorld` only: declining is the simulator's answer to a call it cannot journal as the
/// mapping's own; `Host` has no notion of a world's mapping and scans any address.
#[test]
#[cfg_attr(miri, ignore = "real mappings")]
fn an_address_scan_over_a_world_mapping_is_declined() {
    let w = SimWorld::new();
    let m = w.os().mmap_anon(PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("mmap_anon");
    let at = m.as_ptr().addr();
    let got = catch_unwind(AssertUnwindSafe(|| w.os().pagemap_scan_addresses(at..at + PAGE, &Default::default()).map(drop)));
    let msg = got.expect_err("declined").downcast::<String>().map(|b| *b).unwrap_or_default();
    assert!(msg.contains("is scanned through `pagemap_scan(map, range, ..)`"), "{msg}");
    assert_eq!(w.take_declined().len(), 1);
}

/// The area of a huge-page mapping says the model's page, in the world and on a machine alike.
///
/// Doors: `os.procmap_query`.
#[isolated_test]
#[cfg_attr(miri, ignore = "real mappings")]
fn the_area_of_a_huge_page_mapping_says_its_page() {
    const HUGE: usize = 2 << 20;
    let w = SimWorld::new();
    let m = w
        .os()
        .mmap_anon(HUGE, Prot::READ_WRITE, MapFlags::PRIVATE | MapFlags::HUGETLB | MapFlags::NORESERVE)
        .expect("a huge page");
    let at = m.as_ptr().addr();
    let area = w.os().procmap_query(at + PAGE).expect("the area").expect("mapped");
    assert_eq!((area.range, area.page_size, area.shared), (at..at + HUGE, HUGE, false));
}

/// The address-hinted door: `MAP_FIXED_NOREPLACE` over a mapped address is `EEXIST`, over a free
/// one maps there.
///
/// Isolated: a sibling thread's mapping could take the freed address before the case maps it.
///
/// Doors: `os.mmap_anon_at`.
fn at_address<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let hold = os.mmap_anon(2 * PAGE, Prot::NONE, MapFlags::PRIVATE).expect("mmap_anon");
    let at = hold.as_ptr().addr();
    let mut out = vec![format!("over a mapping {}", shape(&os.mmap_anon_at(at, PAGE, Prot::READ, MapFlags::PRIVATE)))];
    match os.munmap(hold, 0..2 * PAGE) {
        Ok(_) => {}
        Err(HandBackError { error: e, .. }) => out.push(format!("munmap {e}")),
    }
    let m = os.mmap_anon_at(at, PAGE, Prot::READ, MapFlags::PRIVATE);
    out.push(format!("at a freed address {} there {}", shape(&m), m.as_ref().is_ok_and(|m| m.as_ptr().addr() == at)));
    out
}

/// What every world answers to [`at_address`].
const AT_ADDRESS: &[&str] = &["over a mapping errno 17", "at a freed address ok there true"];

#[isolated_test]
#[cfg_attr(miri, ignore = "real mappings")]
fn at_address_on_host() {
    expect(&at_address(&Host)).eq(AT_ADDRESS);
}

#[isolated_test]
#[cfg_attr(miri, ignore = "real mappings")]
fn at_address_on_sim() {
    expect(&at_address(&SimWorld::new())).eq(AT_ADDRESS);
}

/// `MAP_FIXED` outside `mmap_fixed` is `EINVAL` and maps nothing; a huge-page mapping's length is
/// its run's, rounded up to whole huge pages, so its one `munmap` covers what the kernel mapped.
///
/// Doors: `os.mmap_anon`, `os.munmap`.
fn fixed_and_huge<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let fixed = MapFlags::from_bits_retain(MapFlags::PRIVATE.bits() | libc::MAP_FIXED);
    let mut out = vec![format!("anon MAP_FIXED {}", shape(&os.mmap_anon(PAGE, Prot::READ, fixed)))];
    let huge = os.mmap_anon(PAGE, Prot::READ | Prot::WRITE, MapFlags::PRIVATE | MapFlags::HUGETLB | MapFlags::NORESERVE);
    out.push(format!("huge {}", shape(&huge)));
    if let Ok(m) = huge {
        let len = m.len();
        out.push(format!("huge len rounded {}", len > PAGE && len.is_multiple_of(2 << 20)));
        out.push(format!("munmap whole {}", os.munmap(m, 0..len).is_ok()));
    }
    out
}

/// What every world answers to [`fixed_and_huge`].
const FIXED_AND_HUGE: &[&str] = &["anon MAP_FIXED errno 22", "huge ok", "huge len rounded true", "munmap whole true"];

#[test]
#[cfg_attr(miri, ignore = "real mappings")]
fn fixed_and_huge_on_host() {
    expect(&fixed_and_huge(&Host)).eq(FIXED_AND_HUGE);
}

#[test]
#[cfg_attr(miri, ignore = "real mappings")]
fn fixed_and_huge_on_sim() {
    expect(&fixed_and_huge(&SimWorld::new())).eq(FIXED_AND_HUGE);
}

/// A mapping's `smaps` entry: found by its address, its size, page size and flags as the kernel
/// writes them (a memory library reads `KernelPageSize` and `VmFlags` there).
///
/// Isolated: a sibling thread's mapping could merge with this one and change its smaps entry.
///
/// Doors: `os.mmap_anon`, `fs.read_to_string`.
fn smaps_entry<W: RealDescriptors>(w: &W) -> Vec<String> {
    let m = w.os().mmap_anon(4 * PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("mmap_anon");
    let text = w.fs().read_to_string("/proc/self/smaps").expect("smaps");
    let head = format!("{:08x}-", m.as_ptr().addr());
    let entry: Vec<&str> = text.lines().skip_while(|l| !l.starts_with(&head)).take_while(|l| !l.starts_with("VmFlags")).collect();
    let field = |k: &str| entry.iter().find(|l| l.starts_with(k)).map(|l| l.split_whitespace().skip(1).collect::<Vec<_>>().join(" "));
    let flags = text.lines().skip_while(|l| !l.starts_with(&head)).find(|l| l.starts_with("VmFlags")).unwrap_or_default();
    let maps = w.fs().read_to_string("/proc/self/maps").expect("maps");
    let line = maps.lines().find(|l| l.starts_with(&head)).map(|l| l.split_whitespace().nth(1).unwrap_or_default().to_owned());
    vec![
        format!("size {:?}, page {:?}", field("Size:"), field("KernelPageSize:")),
        format!("read and write {}", flags.contains(" rd ") && flags.contains(" wr ")),
        format!("maps {line:?}"),
    ]
}

/// What every world answers to [`smaps_entry`].
const SMAPS_ENTRY: &[&str] = &["size Some(\"16 kB\"), page Some(\"4 kB\")", "read and write true", "maps Some(\"rw-p\")"];

#[isolated_test]
#[cfg_attr(miri, ignore = "real mappings and /proc")]
fn smaps_entry_on_host() {
    expect(&smaps_entry(&Host)).eq(SMAPS_ENTRY);
}

#[isolated_test]
#[cfg_attr(miri, ignore = "real mappings and /proc")]
fn smaps_entry_on_sim() {
    expect(&smaps_entry(&SimWorld::new())).eq(SMAPS_ENTRY);
}

/// A 2 MiB huge page, named by size: a host's default may be 1 GiB.
const HUGE: usize = 2 << 20;

/// The address-hinted door on huge pages keeps hugetlb's rules: a hint off the page is `EINVAL`,
/// one inside a live mapping `EEXIST`, and a free aligned one maps exactly there. With
/// `MAP_NORESERVE` no pool is needed to map, and nothing touches the pages.
///
/// Isolated: a sibling thread's mapping could take the freed address before the case maps it.
///
/// Doors: `os.mmap_anon_at`, `os.munmap`.
fn huge_at_address<W: RealDescriptors>(w: &W) -> Vec<String> {
    let os = w.os();
    let flags = (MapFlags::PRIVATE | MapFlags::NORESERVE).huge_shift(21);
    let hold = os.mmap_anon(8 * HUGE, Prot::NONE, MapFlags::PRIVATE).expect("mmap_anon");
    let at = hold.as_ptr().addr().next_multiple_of(HUGE);
    let mut out = vec![
        format!("off the page {}", shape(&os.mmap_anon_at(at + PAGE, HUGE, Prot::READ_WRITE, flags))),
        format!("inside a mapping {}", shape(&os.mmap_anon_at(at, HUGE, Prot::READ_WRITE, flags))),
    ];
    if let Err(HandBackError { error: e, .. }) = os.munmap(hold, 0..8 * HUGE) {
        out.push(format!("munmap {e}"));
    }
    let m = os.mmap_anon_at(at, HUGE, Prot::READ_WRITE, flags);
    out.push(format!("at a freed aligned address {} there {}", shape(&m), m.as_ref().is_ok_and(|m| m.as_ptr().addr() == at)));
    out
}

/// What every world answers to [`huge_at_address`].
const HUGE_AT_ADDRESS: &[&str] = &["off the page errno 22", "inside a mapping errno 17", "at a freed aligned address ok there true"];

#[isolated_test]
#[cfg_attr(miri, ignore = "real mappings")]
fn huge_at_address_on_host() {
    expect(&huge_at_address(&Host)).eq(HUGE_AT_ADDRESS);
}

#[isolated_test]
#[cfg_attr(miri, ignore = "real mappings")]
fn huge_at_address_on_sim() {
    expect(&huge_at_address(&SimWorld::new())).eq(HUGE_AT_ADDRESS);
}

/// A 1 GiB huge page: a host booted with `default_hugepagesz=1G` has its pool in this size.
const GIB: usize = 1 << 30;

/// The free count of the 1 GiB pool, read through the world's own `/sys`.
fn free_gib_pages<W: World>(w: &W) -> u64 {
    let text = w.fs().read_to_string("/sys/kernel/mm/hugepages/hugepages-1048576kB/free_hugepages").expect("the pool's free count");
    text.trim().parse().expect("a count")
}

/// A private huge-page mapping copies on write, as hugetlb's does: the parent's touch takes one
/// page from the pool, a forked child's write is its own, and the parent's byte is unchanged.
/// `forker`'s `fork_with` forks the process; the mapping under test is `w`'s.
fn private_huge_page<W: RealDescriptors>(w: &W, forker: &SimWorld) -> Vec<String> {
    let before = free_gib_pages(w);
    let m = w.os().mmap_anon(GIB, Prot::READ_WRITE, MapFlags::PRIVATE.huge_shift(30)).expect("mmap_anon");
    let p = m.as_ptr();
    // SAFETY: the run is one huge page, writable, reached only through `p`.
    unsafe { p.write(1) };
    let touched = before - free_gib_pages(w);
    let child = forker.fork_with(|_cw| {
        // SAFETY: the child's copy of the run, as above.
        unsafe { p.write(2) };
        // SAFETY: as above.
        i32::from(unsafe { p.read() } != 2)
    });
    // SAFETY: as above; the child has exited.
    let parent = unsafe { p.read() };
    vec![
        format!("the touch took {touched}"),
        format!("the child read its own write {}", child.value().as_i64() == Some(0)),
        format!("the parent reads {parent}, the pool's free count is down {}", before - free_gib_pages(w)),
    ]
}

/// What every world answers to [`private_huge_page`].
const PRIVATE_HUGE_PAGE: &[&str] = &["the touch took 1", "the child read its own write true", "the parent reads 1, the pool's free count is down 1"];

#[isolated_test]
#[ignore = "hardware: needs two free 1 GiB huge pages (echo 2 | sudo tee /sys/kernel/mm/hugepages/hugepages-1048576kB/nr_hugepages)"]
fn private_huge_page_on_host() {
    expect(&private_huge_page(&Host, &SimWorld::new())).eq(PRIVATE_HUGE_PAGE);
}

#[isolated_test]
#[cfg_attr(miri, ignore = "forks the test process")]
fn private_huge_page_on_sim() {
    let w = world_from("host: { numa: [ { hugepages: { 1GiB: { nr: 2 } } } ] }", "huge-private").expect("a world");
    expect(&private_huge_page(&w, &w)).eq(PRIVATE_HUGE_PAGE);
}
