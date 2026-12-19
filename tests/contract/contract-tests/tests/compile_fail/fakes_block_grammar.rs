//! `library_fakes!` refuses a block it cannot read as written: each wrong key, order or repeat is
//! an error at its token.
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
fn accepts(keys: &Keys) -> Result<Accepted, KeysError> {
    Ok(Accepted::as_declared())
}
fn has() -> bool {
    true
}

library_fakes! { name: P1, "libt.so.1": { fakes: [{ symbol: a, nod: "T_1" }] }, }
library_fakes! { name: P2, "libt.so.1": { fakes: [a], export: {} }, }
library_fakes! { name: P3, "libt.so.1": { fakes: [{ symbol: a, node: "T_1" }, { symbol: a, node: "T_1", function: a_old }] }, }
library_fakes! { name: P4, "libt.so.1": { fakes: [{ symbol: a, node: "T_2", default: true }, { symbol: a, node: "T_1", default: true, function: a_old }] }, }
library_fakes! { name: P5, "libt.so.1": { check: accepts, fakes: [a] }, }
library_fakes! { name: P6, "libt.so.1": { fakes: [a], fakes: [a_old] }, }
library_fakes! { name: P7, probes: { t: has }, "libt.so.1": { fakes: [a] }, }
library_fakes! { name: P8, "libt.so.1": { fakes: [a, { symbol: a, node: "T_1", function: a_old }] }, }
library_fakes! { name: P9, "libt.so.1": { fakes: [{ symbol: a, default: true }] }, }
library_fakes! { name: P10, "libt.so.1": { needs: ["libt.so.1"], fakes: [a] }, }
library_fakes! { name: P11, "libt.so.1": { needs: ["libu.so.1", "libu.so.1"], fakes: [a] }, }
library_fakes! { name: P12, "libt.so.1": { fakes: [a] }, "libt.so.1": { fakes: [a_old] }, }
library_fakes! { name: P13, "libt.so.1": { #[cfg(test)] keys: Keys, check: accepts, fakes: [a] }, }
fn main() {}
