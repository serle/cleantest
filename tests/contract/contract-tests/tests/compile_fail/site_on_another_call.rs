//! A site typed by one call labels no other: `desk.unmap` is a `Site<Unlink>` of `shm`, so the
//! view `at` returns has `unlink` and no `flock`, on `Host` as in a test's world.
#![allow(missing_docs, dead_code, reason = "a misuse fixture: only its compile error matters")]
use std::fs::File;

use worldports::{FlockOp, prelude::*};

mod store {
    worldports::sites! { desk.unmap: shm.unlink }
    pub use self::sites::*;
}

fn lock<W: World>(w: &W, f: &File) {
    let _ = w.at(store::UNMAP).flock(f, FlockOp::SHARED); //~ no method named `flock`
}

fn main() {}
