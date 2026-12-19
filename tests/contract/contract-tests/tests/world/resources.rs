//! The resources a part lends answer alike in both worlds: an anonymous mapping, a shared-memory
//! region, and a resource kept on purpose for the rest of the process.

use std::process;

use cleantest_contract::SimWorld;
use worldports::{Leak, MapFlags, Mapping, MemfdFlags, Os, PageSize, Prot, Shm, ShmRegion, World};
use worldports_host::Host;

use crate::support::expect;

const PAGE: usize = 4096;

/// What a mapping and a region of `w` answer: their lengths, whether they are empty, whether
/// their base is page-aligned, and a page's first byte after it is written and then zeroed.
fn answers<W: World>(w: &W, region: &str) -> Vec<String> {
    let m = w.os().mmap_anon(2 * PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("mmap_anon");
    // SAFETY: the mapping is this function's, private and read-write, and no reference points
    // into it; the write is inside its first page.
    unsafe { m.as_ptr().write(7) };
    // SAFETY: the mapping is anonymous and private, so no file backs it, and only this thread
    // reaches it; no reference points into the range.
    unsafe { m.zero(0..PAGE) };
    // SAFETY: inside the mapping, which is still mapped.
    let zeroed = unsafe { m.as_ptr().read() };
    let r = w.shm().create(region, PAGE, PageSize::Base).expect("a region");
    let out = vec![
        format!("mapping len {} empty {} aligned {}", m.len(), m.is_empty(), m.as_ptr().addr().is_multiple_of(PAGE)),
        format!("zeroed byte {zeroed}"),
        format!("region len {} empty {} aligned {}", r.len(), r.is_empty(), r.as_ptr().addr().is_multiple_of(PAGE)),
    ];
    w.shm().unlink(region).expect("unlink");
    out
}

/// Resources: `mapping.as_ptr`, `mapping.len`, `mapping.is_empty`, `mapping.zero`, `region.as_ptr`, `region.len`, `region.is_empty`.
#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn a_mapping_and_a_region_answer_alike() {
    let host = answers(&Host, &format!("ct-resources-{}", process::id()));
    expect(&host[0].as_str()).eq("mapping len 8192 empty false aligned true");
    expect(&answers(&SimWorld::new(), "orders")).eq(host);
}

/// A descriptor kept on purpose stays open in both worlds, and the test world journals it, so
/// a kept resource is never counted as a leak at the world's end.
/// Resources: `leak.leak`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_descriptor_kept_on_purpose_is_journaled_in_the_test_world() {
    Host.os().memfd_create(c"kept", MemfdFlags::CLOEXEC).expect("memfd_create").leak();
    let w = SimWorld::new();
    w.os().memfd_create(c"kept", MemfdFlags::CLOEXEC).expect("memfd_create").leak();
    expect(&w.journal().lines().iter().any(|l| l.contains("leak"))).eq(true);
}
