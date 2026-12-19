//! `calls:` lists tables of `library_calls!`.
#![allow(missing_docs, dead_code, unused_variables, unused_imports, reason = "a misuse fixture: only its compile error matters")]

use core::{ffi::{c_int, c_void}, num::NonZeroI32};

use cleantest_sim::provider::{Accepted, KeysError, Provider, fake, library_fakes};

extern "C" fn a() -> c_int {
    0
}
extern "C" fn a_old() -> c_int {
    0
}
static NOT_A_TABLE: usize = 7;
library_fakes! { name: P, "libt.so.1": { fakes: [a] }, calls: [NOT_A_TABLE], }

fn main() {}
