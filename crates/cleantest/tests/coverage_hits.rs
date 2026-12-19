//! A test world's coverage record: at its end it writes the sites it hit and the (site,
//! environmental error) pairs it reached to its test's hits file, and the linked site tables beside
//! them, for `cargo cleantest coverage`.

use std::{
    env, fs,
    path::{Path, PathBuf},
};

use cleantest::prelude::*;
use worldports::{OpenOptions, prelude::*};

worldports::sites! {
    covhits.save: fs.sync_all,
    covhits.load: fs.read_to_string,
    covhits.probe: fs.metadata,
    covhits.mark: point,
}

/// This binary's coverage directory: `<target>/cleantest/coverage/<package>/<binary>/`.
fn coverage_dir() -> PathBuf {
    let exe = env::current_exe().expect("the test binary");
    let target = exe.ancestors().find(|a| a.join("CACHEDIR.TAG").is_file()).expect("the target directory");
    let stem = exe.file_stem().expect("a name").to_string_lossy().into_owned();
    let name = stem.rsplit_once('-').map_or(stem.as_str(), |(n, _)| n).to_owned();
    target.join("cleantest").join("coverage").join(env!("CARGO_PKG_NAME")).join(name)
}

/// A record's lines after its `build <id>` line, which every record starts with.
fn after_build(text: &str) -> &str {
    let (build, rest) = text.split_once('\n').expect("a build line");
    assert!(build.starts_with("build "), "no build line: {text}");
    rest
}

fn read(p: &Path) -> String {
    fs::read_to_string(p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

#[test]
#[cfg_attr(miri, ignore = "names a site")]
fn a_world_writes_its_hits_and_the_linked_tables_at_its_end() {
    let slug = {
        let s = Scenario::from_yaml("world:\n  fs: { files: { /s: x } }\n  faults:\n    covhits.load: { fail: EIO, nth: 2 }\nchecks: { x: 1 }");
        let w = s.world();
        let _ = w.at(sites::LOAD).read_to_string("/s");
        let _ = w.at(sites::LOAD).read_to_string("/s");
        let f = w.fs().open("/s", OpenOptions::new().read(true)).expect("open");
        w.at(sites::SAVE).sync_all(&f).expect("synced");
        // An unlabelled call failing with an environmental errno is no site's pair.
        let _ = w.fs().read_to_string("/absent");
        w.at(sites::MARK).reach();
        s.check("x", &1);
        w.test_id().slug()
    };
    let dir = coverage_dir();
    let hits = read(&dir.join(format!("{slug}.hits")));
    expect(&after_build(&hits)).eq("hit covhits.load\nhit covhits.mark\nhit covhits.save\nreached covhits.load EIO\n");
    let tables = read(&dir.join("sites.tables"));
    let ours: Vec<&str> = tables.lines().filter(|l| l.starts_with("covhits.")).collect();
    expect(&ours.len()).eq(4);
    expect(&ours[0]).starts_with("covhits.load fs.read_to_string ");
    expect(&ours[0]).contains_substring(" ENOENT");
    expect(&ours[1]).eq("covhits.mark point");
    expect(&ours[2]).starts_with("covhits.probe fs.metadata ");
    expect(&ours[3]).starts_with("covhits.save fs.sync_all ");
    expect(&ours[3]).contains_substring(" EIO");
}

#[test]
#[cfg_attr(miri, ignore = "names a site")]
fn a_second_world_of_the_test_appends_its_hits() {
    let mut slug = String::new();
    for errno in ["ENOENT", "EIO"] {
        let s = Scenario::from_yaml(&format!("world:\n  fs: {{ files: {{ /s: x }} }}\n  faults:\n    covhits.load: {{ fail: {errno} }}\nchecks: {{ x: 1 }}"));
        let w = s.world();
        let _ = w.at(sites::LOAD).read_to_string("/s");
        s.check("x", &1);
        slug = w.test_id().slug();
    }
    let path = coverage_dir().join(format!("{slug}.hits"));
    let both = "hit covhits.load\nreached covhits.load ENOENT\nhit covhits.load\nreached covhits.load EIO\n";
    expect(&after_build(&read(&path))).eq(both);
}

#[verb]
fn child_loads(w: SimWorld) -> i32 {
    w.fs().write("/s", "x").expect("written");
    let _ = w.at(sites::LOAD).read_to_string("/s");
    w.at(sites::MARK).reach();
    0
}

/// A site reached only in a child counts as the test's: the child's journal lines reach the
/// test's journal under the child's name, and the record reads past it.
#[test]
#[cfg_attr(miri, ignore = "starts a child process")]
fn a_site_reached_only_in_a_child_is_recorded() {
    let slug = {
        let w = SimWorld::new();
        let c = w.child("child_loads").spawn(child_loads);
        expect(&c.value().as_i64()).eq(Some(0));
        w.test_id().slug()
    };
    let hits = read(&coverage_dir().join(format!("{slug}.hits")));
    expect(&after_build(&hits)).eq("hit covhits.load\nhit covhits.mark\n");
}
