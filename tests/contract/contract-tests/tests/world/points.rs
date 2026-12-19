//! The world's points: a point is a catalogue entry (`fs.sync_all`) or a library's site
//! (`vault.save`), one map `world.faults: { <point>: <fault> }`, each `fail:` checked against the
//! entry's catalogue row when the world is built; a site labels one call with `at(site)` and is
//! counted by the journal. Each world is built from its declaration through the hidden
//! `SimWorld` constructor a scenario's load uses (`__private::RunnerWorld::build`).

use std::io;

use cleantest_contract::SimWorld;
use worldports::{OpenOptions, prelude::*};

use crate::support::{BuildError, expect, world_from};

/// A world built from its `world:` block.
fn world(yaml: &str) -> Result<SimWorld, BuildError> {
    world_from(yaml, "points")
}

/// The errno of a result, by name, or `ok`.
fn errno<T>(r: io::Result<T>) -> String {
    match r {
        Ok(_) => "ok".to_owned(),
        Err(e) => e
            .raw_os_error()
            .map_or_else(|| e.kind().to_string(), |n| if n == libc::EIO { "EIO".to_owned() } else { format!("errno {n}") }),
    }
}

/// A fault on a catalogue entry fails the call its `nth:` names, and only it.
#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn a_fault_on_an_entry_fails_its_nth_call() {
    let w = world("fs: { files: { /a: hello } }\nfaults: { fs.read_to_string: { fail: EIO, nth: 2 } }").expect("a world");
    let got: Vec<String> = (0..3).map(|_| errno(w.fs().read_to_string("/a"))).collect();
    expect(&got).eq(vec!["ok", "EIO", "ok"]);
}

/// An errno the entry's row does not list as environmental is refused when the world is
/// built, naming the row's armable errnos.
#[test]
fn an_errno_outside_the_row_is_refused_naming_the_rows_errnos() {
    let e = world("faults: { fs.sync_all: { fail: EBADF } }").map(drop).expect_err("refused").to_string();
    expect(&e).contains_substring("EBADF has no condition sync_all returns to a correct program: EBADF/1 (fd is not a valid open file descriptor) is a misuse, a bug in the caller; it returns: EDQUOT, EINTR, EIO, ENOSPC, EROFS");
}

/// A point that is no entry of its part names the part's calls.
#[test]
fn a_point_that_is_no_call_names_the_parts_calls() {
    let e = world("faults: { fs.fsync: { fail: EIO } }").map(drop).expect_err("refused").to_string();
    expect(&e).contains_substring("`fsync` is not a call of fs; its calls: open, read, read_to_string");
}

/// A site labels one call; a fault on the site fails that call, and the journal counts
/// the site's hits.
#[test]
#[cfg_attr(miri, ignore = "names a site: Miri cannot read the link section")]
fn a_site_is_faulted_and_counted() {
    let w = world("fs: { files: { /s: x } }\nfaults: { vault.save: { fail: EIO, nth: 2 } }").expect("a world");
    let f = w.fs().open("/s", OpenOptions::new().read(true)).expect("open");
    let got: Vec<String> = (0..3).map(|_| errno(w.at(store::SAVE).sync_all(&f))).collect();
    expect(&got).eq(vec!["ok", "EIO", "ok"]);
    expect(&w.journal().hits(store::SAVE)).eq(3);
    // An unlabelled call is the entry's, not the site's.
    w.fs().sync_all(&f).expect("unlabelled");
    expect(&w.journal().hits(store::SAVE)).eq(3);
}

mod store {
    worldports::sites! { vault.r#type: fs.sync_all, vault.save: fs.sync_all }
    pub use self::sites::*;
}

/// A raw-identifier segment is the site's name without `r#`, and its constant is the
/// segment in capitals.
#[test]
fn a_raw_identifier_names_its_site_without_the_prefix() {
    expect(&store::TYPE.name()).eq("vault.type");
}
