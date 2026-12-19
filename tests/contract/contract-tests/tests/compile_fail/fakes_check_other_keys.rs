//! `check:` takes the block's own `keys:` type.
#![allow(missing_docs, dead_code, unused_variables, unused_imports, reason = "a misuse fixture: only its compile error matters")]

use core::{ffi::{c_int, c_void}, num::NonZeroI32};

use cleantest_sim::provider::{Accepted, KeysError, Provider, fake, library_fakes};

extern "C" fn a() -> c_int {
    0
}
extern "C" fn a_old() -> c_int {
    0
}
#[derive(serde::Deserialize)]
pub struct Keys {
    version: u32,
}
#[derive(serde::Deserialize)]
pub struct OtherKeys {
    version: u32,
}
fn accepts_other(keys: &OtherKeys) -> Result<Accepted, KeysError> {
    Ok(Accepted::as_declared())
}
library_fakes! { name: P, "libt.so.1": { keys: Keys, check: accepts_other }, }

fn main() {}
