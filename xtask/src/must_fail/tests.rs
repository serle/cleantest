//! The lane's own checks.

use super::{Entry, passed, repeated};

fn entry(shape: &str) -> Entry {
    Entry {
        shape: shape.into(),
        tests: vec!["t".into()],
        plant: None,
    }
}

#[test]
fn a_shape_listed_twice_and_an_empty_list_are_problems() {
    assert!(repeated(&[entry("a table with no rows"), entry("a skipped test")]).is_empty());
    assert_eq!(repeated(&[entry("a skipped test"), entry("a skipped test")]), ["a skipped test: listed twice"]);
    assert_eq!(repeated(&[]), ["shapes.yaml lists no shape"]);
}

#[test]
fn only_passed_tests_of_the_runner_binary_count() {
    let out = "        PASS [   0.011s] ( 1/3) runner-tests::runner must_fail::a\n        FAIL [   0.011s] ( 2/3) runner-tests::runner must_fail::b\n        PASS [   0.011s] ( 3/3) cleantest-macros fn::c\n";
    assert_eq!(passed(out).into_iter().collect::<Vec<_>>(), ["must_fail::a"]);
}
