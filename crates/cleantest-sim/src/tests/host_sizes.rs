//! The host declaration's sizes and counts (`count`): the one grammar of sizes, and a refusal
//! that names the key.

use std::string::{String, ToString};

use crate::host_decl::{
    SizeDecl,
    convert::{HostDeclError, count},
};

fn text(t: &str) -> SizeDecl {
    SizeDecl::Text(String::from(t))
}

#[test]
fn a_size_is_a_number_or_text_of_the_one_grammar() {
    assert_eq!(count(&SizeDecl::Number(7), "k").ok(), Some(7));
    assert_eq!(count(&text("8g"), "k").ok(), Some(8 << 30));
    assert_eq!(count(&text("8GiB"), "k").ok(), Some(8 << 30));
}

#[test]
fn text_that_is_no_size_is_refused_naming_the_key_and_the_forms() {
    for t in ["", "4kB", "3G", "1 TiB", "16777216t"] {
        let e = count(&text(t), "memory").expect_err(t);
        assert!(matches!(&e, HostDeclError::Value { key, .. } if key == "memory"), "{t}: {e}");
        assert!(e.to_string().contains("`4k`, `2m`, `8g`, `1t`, or `4KiB`"), "{t}: {e}");
    }
}
