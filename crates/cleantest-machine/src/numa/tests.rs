//! Tests of `CpuList`: the kernel's list form both ways, and the bitmask form.

use proptest::{collection::btree_set, prelude::*};

use super::CpuList;

#[test]
fn ranges_and_singles_format_as_the_kernel_does() {
    let l: CpuList = [0, 1, 2, 3, 8, 9, 10, 11, 20].into_iter().collect();
    assert_eq!(l.to_string(), "0-3,8-11,20");
    assert_eq!(CpuList::new().to_string(), "");
}

#[test]
fn the_host_forms_parse() {
    let l: CpuList = "4-19,36-51".parse().expect("a list");
    assert_eq!(l.len(), 32);
    assert!(l.contains(4) && l.contains(51) && !l.contains(20));
    assert!("\n".parse::<CpuList>().expect("empty").is_empty());
    assert_eq!("0-63\n".parse::<CpuList>().expect("a list").len(), 64);
}

#[test]
fn malformed_lists_are_refused() {
    for bad in ["a", "1-", "-1", "3-1", "1,,2", "1 2", " 1", "0-99999"] {
        assert!(bad.parse::<CpuList>().is_err(), "{bad}");
    }
}

#[test]
fn the_mask_form_matches_proc_status() {
    let l: CpuList = "0-3,20-35,52-63".parse().expect("a list");
    assert_eq!(l.to_mask(64), "fff0000f,fff0000f");
    assert_eq!(CpuList::range(0, 3).to_mask(4), "f");
    assert_eq!(CpuList::range(0, 39).to_mask(40), "ff,ffffffff");
}

#[test]
fn intersection_union_and_subset_follow_set_algebra() {
    let a = CpuList::range(0, 7);
    let b: CpuList = "4-11".parse().expect("a list");
    assert_eq!(a.intersection(&b).to_string(), "4-7");
    assert_eq!(a.union(&b).to_string(), "0-11");
    assert!(CpuList::range(1, 2).is_subset(&a));
    assert!(a.intersects(&b));
    assert!(!a.intersects(&CpuList::range(8, 9)));
}

proptest! {
    #[test]
    fn format_then_parse_is_identity(cpus in btree_set(0u32..256, 0..64)) {
        let l: CpuList = cpus.into_iter().collect();
        let back: CpuList = l.to_string().parse().expect("its own text parses");
        prop_assert_eq!(back, l);
    }

    #[test]
    fn parse_then_format_is_identity_on_canonical_text(cpus in btree_set(0u32..256, 1..64)) {
        let text = cpus.into_iter().collect::<CpuList>().to_string();
        prop_assert_eq!(text.parse::<CpuList>().expect("parses").to_string(), text);
    }
}
