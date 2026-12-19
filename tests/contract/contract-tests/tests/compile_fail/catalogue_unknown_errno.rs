//! A catalogue row names its conditions by errno: an errno no table of the C library defines is
//! a compile error at its token, before any test runs.
#![allow(missing_docs, dead_code, reason = "a misuse fixture: only its compile error matters")]

macro_rules! gate {
    ($($t:tt)*) => { $($t)* };
}

cleantest_contract::catalogue! {
    gate: gate,
    rows: ROWS,
    fs.sync_all: { environmental: [EIO, EBADFS] }, //~ cannot find value `EBADFS`
}

fn main() {}
