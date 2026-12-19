//! `assert_fakes_conform!` takes its seven keys, in order.
#![allow(missing_docs, dead_code, unused_variables, unused_imports, reason = "a misuse fixture: only its compile error matters")]

use core::{ffi::{c_int, c_void}, num::NonZeroI32};

use cleantest_sim::provider::{Accepted, KeysError, Provider, fake, library_fakes};

extern "C" fn a() -> c_int {
    0
}
extern "C" fn a_old() -> c_int {
    0
}
library_fakes! { name: P, "libctconform.so.1": { fakes: [a] }, }
cleantest_sim::assert_fakes_conform!(P);

fn main() {}
