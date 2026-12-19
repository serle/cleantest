//! A hash container reports sorted, the same in every run whatever the hasher.
use std::collections::{HashMap, HashSet};

use cleantest::expect;

use crate::support::caught;

#[test]
fn hash_containers_are_sorted_and_stable() {
    let mut first = None;
    for _ in 0..20 {
        let a: HashMap<u32, String> = (0..32).map(|i| (i, format!("s{i}"))).collect();
        let b: HashMap<u32, String> = (0..32).rev().map(|i| (i, format!("s{i}"))).collect();
        expect(&a).eq(&b);
        let set: HashSet<u32> = (0..32).collect();
        expect(&set).eq((0..32).collect::<Vec<u32>>()).is_sorted();
        let set2: HashSet<u32> = (0..32).rev().collect();
        expect(&set).eq(&set2);
        let names: HashSet<&str> = ["spx", "ndx", "rut", "vix"].into_iter().collect();
        expect(&names).is("[ndx, rut, spx, vix]");
        let neg: HashMap<i64, u8> = [(-3, 1), (2, 2), (-10, 3), (7, 4)].into_iter().collect();
        expect(&neg).is("{ -10: 3, -3: 1, 2: 2, 7: 4 }");
        // The report is one text in every run.
        let shown = format!("{a:?}").len();
        let r = caught(|| {
            expect(&set).len(31);
        });
        let line = r.lines().find(|l| l.contains("expected length")).unwrap_or_default().to_owned();
        assert!(shown > 0);
        match &first {
            None => first = Some(line),
            Some(f) => assert_eq!(f, &line),
        }
    }
}
