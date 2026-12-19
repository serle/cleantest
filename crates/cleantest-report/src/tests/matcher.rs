//! `Tree`'s readers and a matcher's name (its type's, in snake case, as a scenario writes it).

use std::{string::String, vec};

use crate::{Detail, Matcher, Tree, matcher_name};

struct Positive;
impl Matcher for Positive {
    fn check(&self, actual: &Tree, _why: Detail<'_>) -> bool {
        actual.as_f64().is_some_and(|v| v > 0.0)
    }
}

#[test]
fn a_tree_reads_its_keys_items_and_numbers() {
    let t = Tree::Map(vec![(Tree::Str("strike".into()), Tree::Int(5100)), (Tree::Str("legs".into()), Tree::List(vec![Tree::Float(0.5)]))]);
    assert_eq!(t.get("strike"), Some(&Tree::Int(5100)));
    assert_eq!(t.get("expiry"), None);
    assert_eq!(t.get("legs").map(Tree::items), Some(&[Tree::Float(0.5)][..]));
    assert_eq!(Tree::Null.items(), &[] as &[Tree]);
    assert_eq!(Tree::Int(3).as_f64(), Some(3.0));
    assert_eq!(Tree::Bool(true).as_f64(), None);
}

#[test]
fn a_matcher_checks_and_is_named_by_its_type_in_snake_case() {
    let mut why = String::new();
    assert!(Positive.check(&Tree::Int(1), &mut why));
    assert!(!Positive.check(&Tree::Float(-0.5), &mut why));
    assert_eq!(matcher_name(&Positive), "positive");
}
