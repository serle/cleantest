//! A label is the argument of the exact call at the caller's location; anything else
//! (a macro, an alias) is `file:line:col`, never another call's argument.
use std::collections::HashMap;

use cleantest::{Expectation, expect, expect as check};

use crate::support::caught;

macro_rules! check_one {
    ($v:expr) => {
        expect(&$v).eq(1)
    };
}

#[test]
fn a_macro_is_labelled_by_its_location() {
    let first = 2;
    let second = 1;
    let r = caught(|| {
        check_one!(first);
        expect(&second).eq(1);
    });
    let line = line!() - 3;
    assert!(r.contains(&format!("  tests/runner/runner-tests/tests/value/engine_labels.rs:{line}:9: expected == 1, got 2\n")), "{r}");
}

#[test]
fn an_alias_is_labelled_by_its_location() {
    let a = 2;
    let b = 1;
    let r = caught(|| {
        check(&a).eq(1);
        check(&b).eq(1);
    });
    let line = line!() - 3;
    assert!(r.contains(&format!("  tests/runner/runner-tests/tests/value/engine_labels.rs:{line}:9: expected == 1, got 2\n")), "{r}");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn strings_and_chars_inside_the_argument_are_skipped() {
    let m: HashMap<&str, u32> = [(")", 2)].into_iter().collect();
    let r = caught(|| {
        expect(&m[")"]).eq(1);
    });
    assert!(r.contains("  m[\")\"]: expected == 1, got 2\n"), "{r}");
    let r = caught(|| {
        expect(&cleantest::m::eq(')').clone().is_some_marker()).eq(true);
    });
    assert!(r.contains("  cleantest::m::eq(')').clone().is_some_marker(): expected == true, got false\n"), "{r}");
}

trait Marker {
    fn is_some_marker(&self) -> bool {
        false
    }
}
impl Marker for Expectation {}
