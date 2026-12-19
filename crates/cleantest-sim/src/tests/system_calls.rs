//! The test world's mapping calls against the real kernel (not under Miri: they are FFI), beside
//! the production world's, which answer the same.

use core::slice;
use std::{
    os::fd::{AsFd, OwnedFd},
    vec::Vec,
};

use worldports::{AsDescriptor, HandBackError, MapFlags, Mapping, Os, Prot, World};
use worldports_host::Host;

use crate::SimWorld;
use cleantest_process::kernel as raw;

const PAGE: usize = 4096;

/// A fresh memfd of `len` bytes.
fn memfd(len: usize) -> OwnedFd {
    let fd = raw::memfd_create(c"cleantest-unit", libc::MFD_CLOEXEC | libc::MFD_ALLOW_SEALING).expect("memfd_create");
    raw::ftruncate(fd.as_fd(), len as u64).expect("ftruncate");
    fd
}

/// The middle of a failed `MAP_FIXED` is never claimed: the runs given back are the head and
/// tail, and dropping them leaves the middle mapped (here the kernel refused before unmapping,
/// so it still holds the reservation's page, which stays writable).
fn map_fixed_failure_keeps_the_middle<W: World>(w: &W)
where
    OwnedFd: AsDescriptor<W::Os>,
{
    let os = w.os();
    let fd = memfd(PAGE);
    let reservation = os.mmap_anon(3 * PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("a reservation");
    let base = reservation.as_ptr();
    // An offset off a page boundary: `EINVAL`.
    let Err(HandBackError { error: e, value: runs }) = os.mmap_fixed(reservation, PAGE..2 * PAGE, &fd, 1, Prot::READ, MapFlags::SHARED) else {
        panic!("a MAP_FIXED at an unaligned offset succeeded");
    };
    assert_eq!(e.raw_os_error(), Some(libc::EINVAL));
    let shapes: Vec<(usize, usize)> = runs.iter().map(|m| (m.as_ptr().addr() - base.addr(), m.len())).collect();
    assert_eq!(shapes, [(0, PAGE), (2 * PAGE, PAGE)]);
    drop(runs);
    let middle = base.wrapping_add(PAGE);
    // SAFETY: the middle page was never unmapped (the kernel refused before touching it) and
    // nothing owns it now: this test writes and reads one byte of it, then gives it up.
    unsafe {
        middle.write(0x5a);
    }
    // SAFETY: as above.
    assert_eq!(unsafe { middle.read() }, 0x5a);
}

#[test]
#[cfg_attr(miri, ignore = "calls the kernel")]
fn a_failed_map_fixed_on_the_host_never_claims_its_range() {
    map_fixed_failure_keeps_the_middle(&Host);
}

#[test]
#[cfg_attr(miri, ignore = "calls the kernel")]
fn a_failed_map_fixed_in_a_test_world_never_claims_its_range() {
    map_fixed_failure_keeps_the_middle(&SimWorld::new());
}

/// `zero` stores zeroes over its range of a test world's mapping, and nowhere else.
#[test]
#[cfg_attr(miri, ignore = "calls the kernel")]
fn zero_stores_zeroes_over_the_range_only() {
    let w = SimWorld::new();
    let m = w.os().mmap_anon(PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("a mapping");
    // SAFETY: the mapping is this test's, private and writable, and only this thread touches it.
    unsafe { m.as_ptr().write_bytes(0xff, PAGE) };
    // SAFETY: as above.
    unsafe { m.zero(8..24) };
    // SAFETY: as above; the 32 bytes read lie inside the page.
    let bytes: Vec<u8> = unsafe { slice::from_raw_parts(m.as_ptr(), 32) }.to_vec();
    assert!(bytes[..8].iter().chain(&bytes[24..]).all(|b| *b == 0xff), "{bytes:?}");
    assert!(bytes[8..24].iter().all(|b| *b == 0), "{bytes:?}");
}

#[test]
#[should_panic(expected = "outside the run")]
#[cfg_attr(miri, ignore = "calls the kernel")]
fn zero_refuses_a_range_past_the_run() {
    let w = SimWorld::new();
    let m = w.os().mmap_anon(PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("a mapping");
    // SAFETY: as above; the call panics before any store.
    unsafe { m.zero(PAGE - 8..PAGE + 8) };
}
