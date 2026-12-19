//! The guide's sample systems under test, as production code would write them.
//!
//! The types the programs drive, with the test kit a library ships beside them.

// The kit names this crate as its users do (`::programs::…`), so the same file also compiles
// outside the crate. Inside it, privacy still lets the kit reach `pub(crate)` items; the
// kit-outside fixture compiles the file outside the crate, where they are errors.
extern crate self as programs;

pub mod bank;
pub mod block;
#[expect(clippy::too_long_first_doc_paragraph, reason = "the module's header is the guide's, shown there as written")]
pub mod blotter;
pub mod book;
pub mod feed;
#[expect(clippy::too_long_first_doc_paragraph, reason = "the module's header is the guide's, shown there as written")]
pub mod gateway;
pub mod gauge;
#[expect(clippy::too_long_first_doc_paragraph, reason = "the module's header is the guide's, shown there as written")]
pub mod limits;
pub mod probe;
pub mod quote;
#[expect(clippy::too_long_first_doc_paragraph, reason = "the module's header is the guide's, shown there as written")]
pub mod reconnect;
pub mod sensors;
pub mod session;
pub mod tape;
pub mod watchlist;

#[expect(clippy::too_long_first_doc_paragraph, reason = "the kit's header is the guide's, shown there as written")]
#[cfg(any(test, feature = "testkit"))]
pub mod testkit;

// Compiled for this crate's unit tests and, behind the non-default `harness` feature, for the
// workspace's integration tests. Not public API.
#[cfg(any(test, feature = "harness"))]
pub mod harness;
