//! The kit-outside fixture: `programs`' test kit compiled outside `programs`.
//!
//! The kit names its crate as `::programs`, as a user would; here it is a module of a crate that
//! depends on `programs` without the kit's own crate access, so it compiles only while the kit
//! uses public items.
//!
//! A fixture crate: a kit compiles outside the crate it ships with, which only a crate boundary
//! can show.
#[expect(clippy::too_long_first_doc_paragraph, reason = "the kit's header is the guide's, shown there as written")]
#[path = "../../programs/src/testkit.rs"]
pub mod testkit;
