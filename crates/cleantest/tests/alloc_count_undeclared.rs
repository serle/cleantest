//! `w.allocs()` in a test binary that declares no `CountingAlloc`: refused, naming the line to add.

use std::panic::{AssertUnwindSafe, catch_unwind};

use cleantest::prelude::*;

#[test]
fn allocs_without_the_counting_allocator_fails_naming_the_line() {
    let w = SimWorld::new();
    let p = catch_unwind(AssertUnwindSafe(|| w.allocs().during(|| ()))).expect_err("refused");
    let m = p.downcast_ref::<String>().cloned().unwrap_or_default();
    expect(&m).contains_substring("#[global_allocator] static A: cleantest::CountingAlloc = cleantest::CountingAlloc::system();");
}
