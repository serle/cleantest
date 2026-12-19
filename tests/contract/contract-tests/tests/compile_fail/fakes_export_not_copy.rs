//! A data export's type is `Copy`: the program reads and writes its bytes, and a fork's child gets a copy of them.
#![allow(missing_docs, dead_code, unused_variables, unused_imports, reason = "a misuse fixture: only its compile error matters")]

use core::{ffi::{c_int, c_void}, num::NonZeroI32};

use cleantest_sim::provider::{Accepted, KeysError, Provider, fake, library_fakes};

extern "C" fn a() -> c_int {
    0
}
extern "C" fn a_old() -> c_int {
    0
}
library_fakes! { name: P, "libt.so.1": { exports: { t_name: { type: String, value: String::new() } } }, }

fn main() {}
