//! The man-page reader's own checks: a body's `Or` sentences, and where the list ends.

use super::{item_break, roff_text};

#[test]
fn a_body_with_or_sentences_is_several_conditions() {
    assert_eq!(roff_text(&[".B EINVAL", "\\fIaddr\\fP is bad.", "Or, len is 0."]), "EINVAL addr is bad. Or, len is 0.");
}

#[test]
fn a_paragraph_after_the_list_is_no_condition() {
    assert!(item_break(".P"));
    assert!(item_break(".TP"));
    assert!(!item_break(".B EINVAL"));
}
