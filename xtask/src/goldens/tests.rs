//! The goldens lane's re-derivation of the quotes: a moved line is rewritten from the capture,
//! and nothing else is touched.

use std::collections::BTreeMap;

use super::{golden_named, located, requote};

const CAPTURE: &str = "\
thread 'goldens::world' failed at tests/runner/runner-tests/tests/goldens.rs:119:13:
---- goldens::world (tests/runner/runner-tests/tests/goldens.rs:119 (inline)) ----
failed: a value differs from its expectation
  expect.limit: expected 6, got 5
";

fn captures() -> BTreeMap<String, String> {
    BTreeMap::from([("world".to_owned(), CAPTURE.to_owned())])
}

#[test]
fn a_moved_location_is_rewritten_from_the_capture() {
    let doc = "\
A failure report ends with the world, `goldens.rs:117` in prose is not a quote:

```text
thread 'goldens::world' failed at tests/runner/runner-tests/tests/goldens.rs:117:13:
---- goldens::world (tests/runner/runner-tests/tests/goldens.rs:117 (inline)) ----
failed: a value differs from its expectation
```
";
    let r = requote(doc, &captures());
    assert_eq!(
        r.text,
        doc.replace("goldens.rs:117:13:", "goldens.rs:119:13:").replace("goldens.rs:117 (inline)", "goldens.rs:119 (inline)")
    );
    assert_eq!(r.stale.len(), 2);
    assert!(
        r.stale[0].starts_with("4: quotes `thread 'goldens::world' failed at tests/runner/runner-tests/tests/goldens.rs:117:13:`"),
        "{:?}",
        r.stale
    );
    assert!(r.text.contains("`goldens.rs:117` in prose"));
}

#[test]
fn a_current_quote_and_an_unknown_golden_are_left_alone() {
    let current = format!("```text\n{CAPTURE}```\n");
    assert_eq!(requote(&current, &captures()), super::Requoted { text: current.clone(), stale: vec![] });
    let other = "```text\n---- goldens::gone (tests/runner/runner-tests/tests/goldens.rs:5 (inline)) ----\n```\n";
    assert!(requote(other, &captures()).stale.is_empty());
}

#[test]
fn a_location_is_masked_with_and_without_its_column() {
    assert_eq!(located("at a/goldens.rs:189, thread quoter"), "at a/goldens.rs:#, thread quoter");
    assert_eq!(located("failed at a/goldens.rs:256:6:"), "failed at a/goldens.rs:#:");
    assert_eq!(golden_named("thread 'goldens::typestate_walk' failed at x"), Some("typestate_walk"));
    assert_eq!(golden_named("---- goldens::world (x) ----"), Some("world"));
    assert_eq!(golden_named("failed: a value differs"), None);
}
