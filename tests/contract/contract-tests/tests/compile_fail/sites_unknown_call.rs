//! A site that labels no call of its part: `sites!` names the part's calls where it is written,
//! rather than a hidden module path.
#![allow(missing_docs, dead_code, reason = "a misuse fixture: only its compile error matters")]

worldports::sites! {
    desk.save: fs.fsync, //~ `fsync` is not a call of fs, a part of the world
}

fn main() {}
