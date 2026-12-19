//! A site no test could name: YAML's `world.faults` and `expect_sites:` take ASCII names, so
//! `sites!` refuses another one where it is written.
#![allow(missing_docs, dead_code, reason = "a misuse fixture: only its compile error matters")]

worldports::sites! {
    desk.sauvé: fs.sync_all, //~ `sauvé` is not ASCII
}

fn main() {}
