//! A conformance fixture's function has the C type of its entry: another type is an error at its key.
#![allow(missing_docs, dead_code, unused_variables, unused_imports, reason = "a misuse fixture: only its compile error matters")]

use core::{ffi::{c_int, c_void}, num::NonZeroI32};

use cleantest_sim::provider::{Accepted, KeysError, Provider, fake, library_fakes};

use cleantest_sim::provider::conformance::calls;
fn ctc_open(s: String) -> String {
    s
}
extern "C" fn ctc_create(n: u32) -> *mut c_void {
    core::ptr::null_mut()
}
extern "C" fn ctc_word() -> *mut c_int {
    core::ptr::null_mut()
}
extern "C" fn ctc_walk(depth: u32) -> c_int {
    0
}
extern "C" fn ctc_pair() -> c_int {
    0
}
extern "C" fn ctc_crash() -> c_int {
    0
}
library_fakes! { name: PROVIDERS, "libctconform.so.1": { fakes: [ctc_open] }, calls: [calls::CALLS], }
cleantest_sim::assert_fakes_conform! { providers: PROVIDERS, open: ctc_open, create: ctc_create, word: ctc_word, walk: ctc_walk, pair: ctc_pair, crash: ctc_crash }

fn main() {}
