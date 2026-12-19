//! The two preludes glob together: nothing in cleantest's prelude is a name googletest's
//! prelude also exports (`Matcher`, `Tree` stay at the crate root); matchers are `m::…`.

use cleantest::{Matcher as CheckMatcher, Tree, prelude::*};
use googletest::prelude::*;
use programs::book::OnTick;

/// googletest's `Matcher`, named through the glob: unambiguous.
fn is_googletest_matcher<M: Matcher<u32>>(_: &M) {}

#[test]
fn both_preludes_glob_together() {
    is_googletest_matcher(&eq(5u32));
    let strikes = vec![4950u32, 5000, 5050];
    expect(&strikes).each(m::gt(4900)).not(m::is_empty()).any_of([m::len(3), m::contains(1)]);
    let _: &dyn CheckMatcher = &OnTick;
    let _ = Tree::Null;
}

/// The traits crate's prelude leaves `Tree` out (a harness with its own `Tree`
/// globs beside it): with both globs, `Tree` is the harness's, unambiguously.
mod harness_tree {
    pub mod harness {
        #[derive(Debug)]
        pub struct Tree;
    }
    #[expect(unused_imports, reason = "the glob is the thing under test: nothing of it is used")]
    use cleantest_contract::prelude::*;
    use harness::*;

    #[test]
    fn a_harness_tree_beside_the_traits_prelude_is_unambiguous() {
        let _: Tree = Tree;
    }
}
