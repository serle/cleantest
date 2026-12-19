//! A row is written by `library_fakes!`, never by hand: its fields are private.
#![allow(missing_docs, dead_code, unused_variables, unused_imports, reason = "a misuse fixture: only its compile error matters")]

use core::{ffi::{c_int, c_void}, num::NonZeroI32};

use cleantest_sim::provider::{Accepted, KeysError, Provider, fake, library_fakes};

const ROW: cleantest_sim::__private::rows::DataRow = cleantest_sim::__private::rows::DataRow { symbol: "t_word", node: None };

fn main() {}
