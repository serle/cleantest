//! The world's sites: a site's fault fires on the calls it labels, a site's fault is tried before
//! its entry's in declared order, a site whose call
//! returns no errno takes no fault, the later actions name their rows, an errno is named by any
//! alias, a row's conditions are classified, and under Miri a site test is told why it fails.
use std::{
    io,
    panic::{AssertUnwindSafe, catch_unwind},
};

use cleantest::prelude::*;
use desk as sites;
use worldports::{FlockOp, OpenOptions, prelude::*};

use crate::support::{caught, payload_text};

/// The errno of a result, by name, or `ok`.
fn errno<T>(r: io::Result<T>) -> String {
    match r {
        Ok(_) => "ok".to_owned(),
        Err(e) => match e.raw_os_error() {
            Some(5) => "EIO".to_owned(),
            Some(28) => "ENOSPC".to_owned(),
            Some(n) => format!("errno {n}"),
            None => e.kind().to_string(),
        },
    }
}

/// A library's table. One name in two tables of one binary is refused where the tables are first
/// read, for every test of the binary, so this binary declares each site once.
mod desk {
    use worldports::sites;

    sites! { desk.put: fs.write, desk.home: env.var }
    pub use self::sites::*;
}

/// A test that names no site reads no table's rows, and a site's fault fires on every call the
/// site labels.
#[test]
#[cfg_attr(miri, ignore = "names a site")]
fn a_sites_fault_fires_on_each_call_it_labels() {
    let s = Scenario::from_yaml("world: { env: { HOME: /h } }\nchecks: { home: /h }");
    s.check("home", &s.world().env().var("HOME").expect("set"));

    let s = Scenario::from_yaml("world:\n  fs: { files: { /p: x } }\n  faults: { desk.put: { fail: EIO } }\nchecks: { got: [EIO, EIO] }");
    let w = s.world();
    let got = vec![errno(w.at(sites::PUT).write("/p", "1")), errno(w.at(sites::PUT).write("/p", "2"))];
    s.check("got", &got);
}

/// When a site's fault and its entry's fault both match a call, the site's fires,
/// whatever the names; the entry's fault, counted but never fired, says which fault took it.
#[test]
#[cfg_attr(miri, ignore = "names a site")]
fn a_sites_fault_is_tried_before_its_entrys() {
    let s = Scenario::from_yaml("world:\n  fs: { files: { /p: x } }\n  faults:\n    fs.write: { fail: ENOSPC, nth: 1 }\n    desk.put: { fail: EIO, nth: 1 }\nchecks: { got: [EIO, ok] }");
    let w = s.world();
    let got = vec![errno(w.at(sites::PUT).write("/p", "1")), errno(w.fs().write("/p", "2"))];
    s.check("got", &got);
    let f = caught(move || {
        drop(w);
        drop(s);
    });
    expect(&f).contains_substring("world.faults.fs.write: the fault never fired: it matched 2 call(s); on 1 its condition held and `world.faults.desk.put`'s fault took the call first");
}

/// A site that labels a call returning no errno (`env.var`) takes no fault: a load
/// error, as the entry form is; `expect_sites:` still counts it.
#[test]
#[cfg_attr(miri, ignore = "names a site")]
fn a_fault_on_a_site_whose_call_returns_no_errno_is_refused() {
    let m = caught(|| drop(Scenario::from_yaml("world: { faults: { desk.home: { fail: EIO } } }\nchecks: { x: 1 }")));
    expect(&m).contains_substring("world.faults.desk.home: `desk.home` labels `env.var`, which returns no errno, so no fault can fire on it; count it with `expect_sites:`");
    let s = Scenario::from_yaml("world: { env: { HOME: /h } }\nchecks: { home: /h }\nexpect_sites: { desk.home: { hits: 1 } }");
    s.check("home", &s.world().at(sites::HOME).var("HOME").expect("set"));
}

/// An action a fault does not have is refused, naming the ones it has; an errno is named by any alias of its
/// value, and the row's spelling is the one a message uses.
#[test]
fn an_action_a_fault_does_not_have_is_refused_and_an_errno_is_named_by_any_alias() {
    let m = caught(|| drop(Scenario::from_yaml("world: { faults: { fs.file.read: { signal: 1 } } }\nchecks: { x: 1 }")));
    expect(&m).contains_substring("world.faults.fs.file.read: `signal:` is no action of a fault");
    // `park:` and `kill:` are built: one acts in a child, named by `of:`; `short:` and
    // `truncate:` are too (`transfers.rs`).
    let m = caught(|| drop(Scenario::from_yaml("world: { faults: { fs.file.read: { park: true } } }\nchecks: { x: 1 }")));
    expect(&m).contains_substring("name the child with `of:`");
    let s = Scenario::from_yaml("world:\n  fs: { files: { /a: x } }\n  faults: { fs.flock: { fail: EAGAIN } }\nchecks: { x: 1 }");
    let w = s.world();
    let f = w.fs().open("/a", OpenOptions::new().read(true)).expect("open");
    let e = w.fs().flock(&f, FlockOp::EXCLUSIVE | FlockOp::NONBLOCK).expect_err("the fault");
    expect(&e.raw_os_error()).some(libc::EWOULDBLOCK);
    s.check("x", &1);
}

/// A row classifies conditions, not bare errnos: `readlink`'s EINVAL has an environmental
/// condition (not a symbolic link), so `fail: EINVAL` arms it; `read`'s two EINVAL conditions are
/// a misuse and an excluded one (a timerfd's), so it is refused, naming each and the row's errnos.
#[test]
fn a_row_classifies_conditions() {
    let s = Scenario::from_yaml("world:\n  fs: { files: { /a: x } }\n  faults: { fs.read_link: { fail: EINVAL, optional: true } }\nchecks: { x: 1 }");
    s.check("x", &1);
    let m = caught(|| drop(Scenario::from_yaml("world: { faults: { fs.file.read: { fail: EINVAL } } }\nchecks: { x: 1 }")));
    expect(&m).contains_substring(
        "world.faults.fs.file.read.fail: EINVAL has no condition file.read returns to a correct program: EINVAL/1 (fd is attached to an object unsuitable for reading) is a misuse, a bug in the caller; EINVAL/2 (fd is a timerfd and the buffer is the wrong size) is excluded (the world's files are regular files); it returns: EINTR, EIO, EISDIR",
    );
}

/// Under Miri, which cannot read a link section, no table is linked, and a
/// test naming a site is told so and how to mark it; elsewhere the site is known.
#[test]
fn under_miri_a_site_test_is_told_why_it_fails() {
    let r = catch_unwind(AssertUnwindSafe(|| {
        let s = Scenario::from_yaml("world: {}\nchecks: { x: 1 }\nexpect_sites: { desk.put: { hits: 0 } }");
        s.check("x", &1);
    }));
    if cfg!(miri) {
        let e = r.expect_err("no table under Miri");
        let m = payload_text(&*e);
        expect(&m).contains_substring(
            "expect_sites.desk.put: `desk.put` is a library's site, and under Miri no `sites!` table is linked: Miri cannot read a link section; mark this test `#[cfg_attr(miri, ignore = \"names a site\")]`",
        );
    } else {
        expect(&r.is_ok()).eq(true);
    }
}
