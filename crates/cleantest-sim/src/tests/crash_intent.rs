//! The crash model's intent records: what one recorder writes another reads back, even when the
//! writer was killed part-way.

use std::{format, path::PathBuf, string::String, vec::Vec};

use proptest::prelude::*;

use crate::fs::crash::NameOp;

/// A path the world's files may have: absolute, no newline or NUL (the record's separators).
fn path() -> impl Strategy<Value = PathBuf> {
    proptest::collection::vec("[a-zA-Z0-9 ._-]{1,12}", 1..4).prop_map(|parts| PathBuf::from(format!("/{}", parts.join("/"))))
}

fn name_op() -> impl Strategy<Value = NameOp> {
    prop_oneof![
        (path(), path()).prop_map(|(dir, name)| NameOp::Create { dir, name }),
        (path(), path(), proptest::option::of(path())).prop_map(|(dir, name, keep)| NameOp::Remove { dir, name, keep }),
        (path(), path(), proptest::option::of(path())).prop_map(|(from, to, keep)| NameOp::Rename { from, to, keep }),
    ]
}

proptest! {
    #[test]
    #[cfg_attr(miri, ignore = "proptest runs too many cases under Miri")]
    fn an_intent_record_reads_back_as_written(op in name_op(), pending in proptest::collection::vec(path(), 0..3)) {
        let text = op.encode(&pending);
        prop_assert_eq!(NameOp::decode(&text), Some((op, pending)));
    }

    #[test]
    #[cfg_attr(miri, ignore = "proptest runs too many cases under Miri")]
    fn a_record_cut_short_reads_as_none_or_a_whole_field_prefix(op in name_op(), cut in 0usize..200) {
        // A killed recorder leaves a prefix; decode never panics on one, and what it reads is
        // the operation as written whenever every field's line is there.
        let text = op.encode(&[]);
        // The generated paths are ASCII, so every byte offset is a character boundary.
        let cut = cut.min(text.len());
        if let Some((read, _)) = NameOp::decode(&text[..cut]) {
            prop_assert_eq!(read, op);
        }
    }
}

#[test]
fn hostile_records_are_refused() {
    for text in ["", "create", "create\n/d", "move\n/a\n/b\n\n\n", "remove\n/d\n/n\n"] {
        assert_eq!(NameOp::decode(text), None, "{text:?}");
    }
    let with_pending: Vec<String> = ["/a", "/b"].map(String::from).to_vec();
    let op = NameOp::Create {
        dir: PathBuf::from("/d"),
        name: PathBuf::from("/d/f"),
    };
    let text = op.encode(&with_pending.iter().map(PathBuf::from).collect::<Vec<_>>());
    assert_eq!(text, "create\n/d\n/d/f\n/a\0/b\n");
}
