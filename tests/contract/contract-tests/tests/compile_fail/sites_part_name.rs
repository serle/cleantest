//! A library's site named under a part's name: a point's first segment says whether it is a
//! part's entry or a library's site, so `sites!` refuses the clash where it is written.
#![allow(missing_docs, dead_code, reason = "a misuse fixture: only its compile error matters")]

worldports::sites! {
    fs.save: fs.sync_all, //~ `fs` is a part of the world
}

fn main() {}
