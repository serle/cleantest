//! A third-party C library, libctquote (a quote book for equity index options), with its own
//! catalogue of calls and its own simulated library in cleantest's format: any crate can
//! simulate a library. [`book`] is what a consumer writes; [`quote`] the catalogue; `sim`
//! (feature `sim`) the fakes and the block that says what is simulated.
//!
//! A fixture crate: a third-party crate plugs in with its own build script, features and link
//! line, which only a crate of its own has.

mod built;

pub mod book;
pub mod quote;
#[cfg(feature = "sim")]
pub mod sim;

pub use book::{Admin, Book, OLDEST, QuoteError, Quotes};
pub use built::BUILT_LIBRARY;
