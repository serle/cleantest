//! A point is reached, never called: a bare point has `reach` and no part's call (its
//! `reach_with` takes `()`, so a payload is a type mismatch), and a payload point has
//! `reach_with` of its own payload's type and no `reach`. A payload's type is checked by binding
//! `reach_with` to the function type a caller would need, so each error names this file alone.
#![allow(missing_docs, dead_code, reason = "a misuse fixture: only its compile error matters")]
use std::fs::File;

use worldports::{At, Point, prelude::*};

mod desk {
    worldports::sites! {
        desk.after_publish: point,
        desk.before_quote: point(u64),
    }
    pub use self::sites::*;
}

fn bare<W: World>(w: &W, f: &File) {
    let _: fn(At<'_, W, Point>, &mut u64) = At::<'_, W, Point>::reach_with; //~ mismatched types
    let _ = w.at(desk::AFTER_PUBLISH).sync_all(f); //~ no method named `sync_all`
}

fn payload<W: World>(w: &W) {
    let mut price = 4800_u64;
    w.at(desk::BEFORE_QUOTE).reach(&mut price); //~ no method named `reach`
    let _: fn(At<'_, W, Point<u64>>, &mut i32) = At::<'_, W, Point<u64>>::reach_with; //~ mismatched types
}

fn main() {}
