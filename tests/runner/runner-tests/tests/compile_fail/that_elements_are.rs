//! `.that(m)` takes a googletest matcher over every borrow of the value (`M: for<'x>
//! Matcher<&'x T>`). googletest's collection macros build a matcher for one borrow, so a nested
//! collection matcher does not compile here: rustc's error, captured. cleantest's twins are
//! `.is("[3, 2]")` for `elements_are!`, `.unordered_elements_are([..])` for
//! `unordered_elements_are!`, and `.is("[{ qty: 3, .. }, ..]")` for a nested pattern.
use cleantest::prelude::*;
use googletest::prelude::*;

fn a_collection_macro_through_that() {
    let v: Vec<u32> = vec![3, 2];
    expect(&v).that(elements_are![eq(&3), eq(&2)]); //~ one type is more general than the other
}

fn main() {
    a_collection_macro_through_that();
}
