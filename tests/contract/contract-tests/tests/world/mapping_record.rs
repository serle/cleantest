//! The record of a process's mappings, as the kernel keeps its own: a call on a part of a mapping
//! splits it there, and `w.mappings()`, `/proc/self/maps` and `/proc/self/smaps` show the parts.

use cleantest_contract::SimWorld;
use worldports::{Advice, Leak as _, MapFlags, MappingOf, Prot, Unmapped, prelude::*};

use crate::support::{expect, world_from};

const PAGE: usize = 4096;

/// The recorded runs, in pages from `base`, with their protection as `maps` writes it.
fn recorded(w: &SimWorld, base: usize) -> Vec<(usize, usize, String)> {
    let letter = |p: Prot, bit, c| if p.contains(bit) { c } else { '-' };
    w.mappings()
        .iter()
        .map(|m| {
            let perms = [letter(m.prot, Prot::READ, 'r'), letter(m.prot, Prot::WRITE, 'w')];
            ((m.addr - base) / PAGE, m.len / PAGE, perms.iter().collect())
        })
        .collect()
}

/// The lines of the projected file `path` that start with an address range, as [`recorded`].
fn projected(w: &SimWorld, path: &str, base: usize) -> Vec<(usize, usize, String)> {
    let text = w.fs().read_to_string(path).expect("the projected file");
    let hex = |s: &str| usize::from_str_radix(s, 16).ok();
    text.lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            let (from, to) = words.next()?.split_once('-')?;
            let (from, to) = (hex(from)?, hex(to)?);
            Some(((from - base) / PAGE, (to - from) / PAGE, words.next()?[..2].to_owned()))
        })
        .collect()
}

#[track_caller]
fn shows(w: &SimWorld, base: usize, want: &[(usize, usize, &str)]) {
    let want: Vec<_> = want.iter().map(|&(at, len, perms)| (at, len, perms.to_owned())).collect();
    assert_eq!(recorded(w, base), want, "`w.mappings()`");
    for path in ["/proc/self/maps", "/proc/self/smaps"] {
        assert_eq!(projected(w, path, base), want, "{path}");
    }
}

fn six_pages(w: &SimWorld) -> (MappingOf<SimWorld>, usize) {
    let map = w.os().mmap_anon(6 * PAGE, Prot::READ_WRITE, MapFlags::PRIVATE).expect("a mapping");
    let base = map.as_ptr().addr();
    (map, base)
}

#[test]
#[cfg_attr(miri, ignore = "real syscalls")]
fn protecting_a_part_splits_the_record_and_giving_it_back_joins_it() {
    let w = SimWorld::new();
    let (map, base) = six_pages(&w);
    shows(&w, base, &[(0, 6, "rw")]);
    w.os().mprotect(&map, 2 * PAGE..3 * PAGE, Prot::READ).expect("a page in the middle");
    shows(&w, base, &[(0, 2, "rw"), (2, 1, "r-"), (3, 3, "rw")]);
    w.os().mprotect(&map, PAGE..4 * PAGE, Prot::NONE).expect("a range over three parts");
    shows(&w, base, &[(0, 1, "rw"), (1, 3, "--"), (4, 2, "rw")]);
    w.os().mprotect(&map, 0..6 * PAGE, Prot::READ_WRITE).expect("all of it");
    shows(&w, base, &[(0, 6, "rw")]);
}

#[test]
#[cfg_attr(miri, ignore = "real syscalls")]
fn advice_on_a_part_leaves_the_record_whole_and_unmapping_one_leaves_the_rest() {
    let w = SimWorld::new();
    let (map, base) = six_pages(&w);
    w.os().mprotect(&map, 0..PAGE, Prot::NONE).expect("a guard page");
    w.os().madvise(&map, 2 * PAGE..3 * PAGE, Advice::DontNeed).expect("advice");
    shows(&w, base, &[(0, 1, "--"), (1, 5, "rw")]);
    let Unmapped { head, tail, .. } = w.os().munmap(map, 3 * PAGE..4 * PAGE).map_err(|e| e.error).expect("a hole");
    shows(&w, base, &[(0, 1, "--"), (1, 2, "rw"), (4, 2, "rw")]);
    drop((head, tail));
    shows(&w, base, &[]);
}

/// Pages of one kept mapping are kept whatever their protection, and one that is not kept is one
/// leak, not one for each part.
#[test]
#[cfg_attr(miri, ignore = "real syscalls")]
fn a_mapping_in_parts_is_kept_or_leaked_as_one() {
    let w = SimWorld::new();
    let (map, _) = six_pages(&w);
    w.os().mprotect(&map, 5 * PAGE..6 * PAGE, Prot::NONE).expect("a guard page");
    map.leak();
    assert!(w.mappings().iter().all(|m| m.kept), "{:?}", w.mappings());
}

/// A call on a range that spans parts of a huge-page mapping keeps hugetlb's rule of whole pages.
#[test]
#[cfg_attr(miri, ignore = "real syscalls")]
fn a_huge_page_mapping_in_parts_is_still_one_to_the_calls_made_on_it() {
    const HUGE: usize = 2 << 20;
    let w = world_from("host: { numa: [ { hugepages: { 2MiB: { nr: 4 } } } ] }", "huge-parts").expect("a world");
    let map = w.os().mmap_anon(3 * HUGE, Prot::READ_WRITE, MapFlags::PRIVATE.huge_shift(21)).expect("three huge pages");
    w.os().mprotect(&map, HUGE..2 * HUGE, Prot::READ).expect("the second page");
    expect(&w.mappings().len()).eq(3);
    let part = w.os().mprotect(&map, 0..HUGE + PAGE, Prot::READ).map_err(|e| e.raw_os_error());
    expect(&part).err(Some(libc::EINVAL));
    w.os().mprotect(&map, 0..3 * HUGE, Prot::READ_WRITE).expect("all three");
    expect(&w.mappings().len()).eq(1);
    expect(&w.pool(HUGE).expect("the pool").rsvd).eq(3_u64);
}
