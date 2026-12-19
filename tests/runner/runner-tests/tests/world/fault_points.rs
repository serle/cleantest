//! The world's points: one map `world.faults: { <point>: <fault> }`, a point one
//! catalogue entry (`fs.read`, `fs.file.read`) counted once at the method the SUT entered, an
//! errno checked against the entry's row at load, two faults on one point counted alike, a
//! library's site labelled with `at(site)` and counted with `expect_sites:`.
use std::{io, io::Read, process::id};

use cleantest::prelude::*;
use store as sites;
use worldports::{Call, LoadFlags, Loader, OpenOptions, Site, Sites, prelude::*};
use worldports_host::Host;

use crate::support::caught;

/// The errno of a result, by name, or `ok`.
fn errno<T>(r: io::Result<T>) -> String {
    match r {
        Ok(_) => "ok".to_owned(),
        Err(e) => match e.raw_os_error() {
            Some(5) => "EIO".to_owned(),
            Some(13) => "EACCES".to_owned(),
            Some(n) => format!("errno {n}"),
            None => e.kind().to_string(),
        },
    }
}

/// Two faults on one point both count every matching call, so the second fires on
/// its own `nth:` even when the first fired before it.
#[test]
fn two_faults_on_one_point_count_every_call() {
    let s = Scenario::from_yaml(
        "world:\n  fs: { files: { /a: hello } }\n  faults:\n    fs.read_to_string: [ { fail: EIO, path: /a, nth: 1 }, { fail: EACCES, path: /a, nth: 2 } ]\nchecks: { got: [EIO, EACCES, ok, ok] }",
    );
    let w = s.world();
    let got: Vec<String> = (0..4).map(|_| errno(w.fs().read_to_string("/a"))).collect();
    s.check("got", &got);
}

/// A fault on any path counts the calls the first fault took.
#[test]
fn a_fault_after_one_that_fired_still_counts_that_call() {
    let s = Scenario::from_yaml(
        "world:\n  fs: { files: { /a: hello } }\n  faults:\n    fs.read_to_string: [ { fail: EIO, path: /a, nth: 2 }, { fail: EACCES, nth: 3 } ]\nchecks: { got: [ok, EIO, EACCES, ok] }",
    );
    let w = s.world();
    let got: Vec<String> = (0..4).map(|_| errno(w.fs().read_to_string("/a"))).collect();
    s.check("got", &got);
}

/// `fs.read` is the part's whole-file read; a world file's own reads are
/// `fs.file.read*`, each counted once at the method the SUT entered, never at the reads std
/// makes inside it.
#[test]
fn the_parts_read_and_a_files_read_are_two_points() {
    let s = Scenario::from_yaml("world:\n  fs: { files: { /a: hello } }\n  faults:\n    fs.read: { fail: EIO, path: /a, nth: 2 }\nchecks: { got: [ok, ok, EIO, ok] }");
    let w = s.world();
    let mut got = vec![errno(w.fs().read("/a"))];
    let mut f = w.fs().open("/a", OpenOptions::new().read(true)).expect("open");
    let mut t = String::new();
    got.push(errno(f.read_to_string(&mut t)));
    got.push(errno(w.fs().read("/a")));
    got.push(errno(w.fs().read("/a")));
    s.check("got", &got);
}

/// A file's `read_to_string` is its own point, `fs.file.read_to_string`, one call however many
/// reads std makes inside it.
#[test]
fn a_files_read_to_string_is_one_call_of_its_own_point() {
    let s = Scenario::from_yaml(
        "world:\n  fs: { files: { /a: hello } }\n  faults:\n    fs.file.read_to_string: { fail: EIO, path: /a, nth: 2 }\n    fs.file.read: { fail: EINTR, path: /a, optional: true }\nchecks: { got: [ok, EIO] }",
    );
    let w = s.world();
    let mut got = vec![];
    for _ in 0..2 {
        let mut f = w.fs().open("/a", OpenOptions::new().read(true)).expect("open");
        let mut t = String::new();
        got.push(errno(f.read_to_string(&mut t)));
    }
    s.check("got", &got);
}

/// A fault's `path:` matches the path the world maps, whatever its spelling.
#[test]
fn a_faults_path_matches_every_spelling_of_it() {
    let s = Scenario::from_yaml("world:\n  fs: { files: { /d/a: x } }\n  faults:\n    fs.read_to_string: { fail: EIO, path: /d/a }\nchecks: { got: [EIO, EIO, EIO] }");
    let w = s.world();
    let got: Vec<String> = ["/d/./a", "/d//a", "/d/b/../a"].iter().map(|p| errno(w.fs().read_to_string(p))).collect();
    s.check("got", &got);
}

/// `times:` bounds how many calls a fault fires on.
#[test]
fn times_bounds_the_calls_a_fault_fires_on() {
    let s = Scenario::from_yaml("world:\n  fs: { files: { /a: x } }\n  faults:\n    fs.read: { fail: EIO, nth: 2, times: 2 }\nchecks: { got: [ok, EIO, EIO, ok] }");
    let w = s.world();
    let got: Vec<String> = (0..4).map(|_| errno(w.fs().read("/a"))).collect();
    s.check("got", &got);
}

/// An errno the call cannot return to a correct program is refused at load, naming the row.
#[test]
fn an_errno_outside_the_calls_row_is_refused_at_load() {
    let m = caught(|| drop(Scenario::from_yaml("world: { faults: { fs.sync_all: { fail: EBADF } } }\nchecks: { x: 1 }").world()));
    expect(&m).contains_substring("world.faults.fs.sync_all.fail: EBADF has no condition sync_all returns to a correct program: EBADF/1 (fd is not a valid open file descriptor) is a misuse, a bug in the caller; it returns: EDQUOT, EINTR, EIO, ENOSPC, EROFS");
}

/// A point that is no entry lists the part's entries.
#[test]
fn a_point_that_is_not_a_call_lists_the_parts_calls() {
    let m = caught(|| drop(Scenario::from_yaml("world: { faults: { fs.fsync: { fail: EIO } } }\nchecks: { x: 1 }").world()));
    expect(&m).contains_substring("world.faults.fs.fsync: `fsync` is not a call of fs; its calls: open, read, read_to_string");
    expect(&m).contains_substring("file.read_to_string");
}

/// The old spellings are refused with the new one.
#[test]
fn the_old_spellings_name_the_map() {
    let m = caught(|| drop(Scenario::from_yaml("world: { fs: { faults: [ { call: read, errno: EIO } ] } }\nchecks: { x: 1 }").world()));
    expect(&m).contains_substring("world.fs.faults: faults live in one map under `world.faults`");
    let m = caught(|| drop(Scenario::from_yaml("world: { faults: { fs.read: { errno: EIO } } }\nchecks: { x: 1 }").world()));
    expect(&m).contains_substring("world.faults.fs.read: the action is `fail: <ERRNO>`");
    let m = caught(|| drop(Scenario::from_yaml("world: { faults: { loader.open: { fail: EIO } } }\nchecks: { x: 1 }").world()));
    expect(&m).contains_substring("a fault on the loader, whose answers `world.libraries` declares (`absent`, or `{ fails: \"<the loader's text>\" }`), never fires");
}

/// `world.random` is refused at load, saying where the numbers come from.
#[test]
fn world_random_is_refused_naming_its_home() {
    let m = caught(|| drop(Scenario::from_yaml("world: { random: { seed: 42 } }\nchecks: { x: 1 }").world()));
    expect(&m).contains_substring("`world.random:` is not a key of the world: the world's random numbers");
}

mod store {
    //! A library's site table, as `sites!` writes it.
    use worldports::sites;

    sites! { desk.save: fs.sync_all, desk.load: fs.read_to_string }
    pub use self::sites::*;
}

/// A labelled call is the call; a test world journals it, a fault on its site fires,
/// and `expect_sites:` counts it.
#[test]
#[cfg_attr(miri, ignore = "names a site")]
fn a_site_is_counted_and_faulted() {
    let s = Scenario::from_yaml(
        "world:\n  fs: { files: { /s: x } }\n  faults:\n    desk.load: { fail: EIO, nth: 2 }\nchecks: { got: [ok, EIO, ok] }\nexpect_sites: { desk.load: { hits: 2 }, desk.save: { hits: 1 } }",
    );
    let w = s.world();
    let mut got = vec![errno(w.at(sites::LOAD).read_to_string("/s"))];
    got.push(errno(w.at(sites::LOAD).read_to_string("/s")));
    got.push(errno(w.fs().read_to_string("/s")));
    let f = w.fs().open("/s", OpenOptions::new().read(true)).expect("open");
    w.at(sites::SAVE).sync_all(&f).expect("synced");
    expect(&w.journal().hits(sites::LOAD)).eq(2);
    expect(&w.journal().lines().join("\n")).contains_substring("site.desk.save fs.sync_all @0s");
    s.check("got", &got);
}

/// On `Host` the labelled call is the call.
#[test]
fn a_site_on_system_is_the_call() {
    let dir = Host.env().temp_dir().join(format!("cleantest-fault-points-{}", id()));
    Host.fs().create_dir_all(&dir).expect("a directory");
    let p = dir.join("s");
    Host.fs().write(&p, "1").expect("written");
    expect(&Host.at(sites::LOAD).read_to_string(&p).expect("read")).eq("1");
    Host.fs().remove_file(&p).expect("removed");
    Host.fs().remove_dir(&dir).expect("removed");
}

/// A site reached fewer times than expected fails the test, naming the site.
#[test]
#[cfg_attr(miri, ignore = "names a site")]
fn a_site_reached_less_than_expected_fails() {
    let f = caught(|| {
        let s = Scenario::from_yaml("world: { fs: { files: { /s: x } } }\nchecks: { x: 1 }\nexpect_sites: { desk.load: { hits: 1 } }");
        let _ = s.world();
        s.check("x", &1);
    });
    expect(&f).contains_substring("expect_sites.\"desk.load\".hits: expected 1, got 0");
}

/// `$is_sorted` on a list of maps is refused, never a verdict.
#[test]
fn is_sorted_on_a_list_of_maps_is_refused() {
    #[derive(Report)]
    struct Level {
        price: u32,
    }
    let f = caught(|| {
        expect(&vec![Level { price: 1 }, Level { price: 2 }]).is_sorted();
    });
    expect(&f).contains_substring("$is_sorted cannot order a list of maps");
}

/// The test world's loader refuses a mode `dlopen` refuses, in glibc's words.
#[test]
fn a_load_mode_with_neither_now_nor_lazy_is_refused() {
    let w = SimWorld::new();
    // SAFETY: a test world loads nothing, so no initialiser runs.
    let e = unsafe { w.loader().open(c"libquote.so.1", LoadFlags::LOCAL) }.expect_err("an invalid mode");
    expect(&e.to_string()).eq("libquote.so.1: invalid mode for dlopen(): Invalid argument");
}

/// A site point is checked at load against the `sites!` tables the test
/// binary links, with nothing passed: an unknown site, and an errno the labelled call cannot
/// give.
#[test]
#[cfg_attr(miri, ignore = "names a site")]
fn a_site_point_is_checked_against_the_linked_tables() {
    let m = caught(|| drop(Scenario::from_yaml("world: { faults: { desk.lod: { fail: EIO } } }\nchecks: { x: 1 }")));
    // One binary links every module's tables, so the list holds other modules' sites too.
    expect(&m).contains_substring("world.faults.desk.lod: `desk.lod` is no site of the `sites!` tables this test links; their sites: ");
    expect(&m).contains_substring("desk.save");
    expect(&m).contains_substring("desk.load");
    let m = caught(|| drop(Scenario::from_yaml("world: { faults: { desk.save: { fail: EBADF } } }\nchecks: { x: 1 }")));
    expect(&m).contains_substring("world.faults.desk.save.fail: EBADF has no condition sync_all returns to a correct program");
    let m = caught(|| drop(Scenario::from_yaml("world: {}\nchecks: { x: 1 }\nexpect_sites: { desk.lod: { hits: 1 } }")));
    expect(&m).contains_substring("expect_sites.desk.lod: `desk.lod` is no site of the `sites!` tables this test links");
    let rows: Vec<(&str, &str)> = Sites::linked().iter().flat_map(Sites::rows).copied().collect();
    expect(&rows.iter().filter(|(site, _)| matches!(*site, "desk.save" | "desk.load")).count()).eq(2);
}

/// A catalogue of another interface implements `Call` for its own types.
#[test]
fn a_third_party_catalogue_implements_call() {
    struct MemAlloc;
    impl Call for MemAlloc {
        const ENTRY: &'static str = "cuda.cuMemAlloc_v2";
    }
    const ALLOC: Site<MemAlloc> = Site::__new("devlib.alloc");
    expect(&ALLOC.name()).eq("devlib.alloc");
}

/// `of:` names a process whose calls a fault fails: read where the scenario's children run inside
/// the run, refused where they are real processes, with no faults of the test's.
#[test]
#[cfg_attr(miri, ignore = "a world's files are foreign calls Miri cannot make")]
fn a_fault_names_a_process_only_in_a_scheduled_scenario() {
    let faults = "faults: { fs.write: { fail: EIO, of: writer, optional: true } }";
    Scenario::from_yaml(&format!("world: {{ threads: {{ seeds: 2 }}, {faults} }}\nchecks: {{ wrote: ok }}")).each_seed(|s| {
        let w = s.world();
        s.check("wrote", &errno(w.fs().write("/price", "4800")));
    });
    let m = caught(|| drop(Scenario::from_yaml(&format!("world: {{ {faults} }}\nchecks: {{ wrote: ok }}"))));
    expect(&m).contains_substring("world.faults.fs.write.of: ");
}
