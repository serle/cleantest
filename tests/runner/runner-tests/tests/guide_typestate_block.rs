//! A memory library's `Block<K, S, A>`, its stage `S` and its
//! holder `A` the state, its kind `K` fixed. A refused stage hands the block back, so the next
//! step retries it; `release` takes the block, and its report is the step's output.
use cleantest::prelude::*;
use programs::block::{AnyBlock, Hugetlb};

#[test]
fn a_refused_populate_is_retried_then_the_block_is_released() {
    AnyBlock::<Hugetlb>::scenario(
        r"
        sut: { len: 4194304, fail_at: Populate }
        steps:
          - place
          - populate:
            expect_error: { HugePagesUnavailable: { need: 2 } }
          - populate
          - reach
          - prime_zeroed
          - quiesce
          - release:
            out: { zeroed: false, len: 4194304 }
        expect: { state: Gone, by: release }
        ",
    )
    .run();
}
