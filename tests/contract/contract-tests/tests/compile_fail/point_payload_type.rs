//! A payload point names one type, its payload's.
#![allow(missing_docs, dead_code, reason = "a misuse fixture: only its compile error matters")]

mod desk {
    worldports::sites! {
        desk.before_quote: point(u64, u32), //~ a payload point names one type
        desk.after_publish: point,
    }
}

fn main() {}
