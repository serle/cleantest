//! The binary as cargo runs it: its exit code and what it says for each command line, a capture
//! of this machine loaded back as a world's host, and the coverage of sites this test's own worlds
//! hit.

#[cfg(feature = "capture_host")]
use std::fs;
use std::{
    env,
    path::PathBuf,
    process::{Command, Output},
};

use cleantest::prelude::*;
use worldports::{OpenOptions, prelude::*};

worldports::sites! {
    covcli.save: fs.sync_all,
    covcli.load: fs.read_to_string,
    covcli.probe: fs.metadata,
}

fn cargo_cleantest(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cargo-cleantest")).args(args).output().expect("the binary runs")
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn an_unknown_subcommand_exits_2_naming_it() {
    let out = cargo_cleantest(&["cleantest", "frobnicate"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = text(&out.stderr);
    assert!(stderr.contains("unknown subcommand `frobnicate`") && stderr.contains("usage:"), "{stderr}");
}

#[test]
fn no_subcommand_exits_2() {
    assert_eq!(cargo_cleantest(&["cleantest"]).status.code(), Some(2));
}

#[test]
fn help_exits_0_with_the_usage() {
    let out = cargo_cleantest(&["cleantest", "--help"]);
    assert!(out.status.success());
    assert!(text(&out.stdout).starts_with("usage: cargo cleantest"));
}

#[test]
fn every_subcommand_s_help_exits_0() {
    for sub in ["capture-host", "coverage"] {
        let out = cargo_cleantest(&["cleantest", sub, "--help"]);
        assert!(out.status.success(), "{sub}: {}", text(&out.stderr));
        assert!(text(&out.stdout).starts_with(&format!("usage: cargo cleantest {sub}")), "{sub}");
    }
}

/// What `capture-host` writes is the start of a scenario as it stands, and its world reads this
/// machine's values.
#[test]
#[cfg(feature = "capture_host")]
fn a_capture_of_this_machine_loads_as_a_worlds_host() {
    let out = cargo_cleantest(&["cleantest", "capture-host"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    let yaml = text(&out.stdout);
    assert!(text(&out.stderr).contains("left out: the kernel command line"));
    let s = Scenario::from_yaml(&format!("{yaml}checks: {{ x: 1 }}"));
    let w = s.world();
    let release = fs::read_to_string("/proc/sys/kernel/osrelease").expect("this machine's release");
    expect(&w.fs().read_to_string("/proc/sys/kernel/osrelease").expect("the world's release").trim()).eq(release.trim());
    let online = fs::read_to_string("/sys/devices/system/cpu/online").expect("this machine's CPUs");
    expect(&w.fs().read_to_string("/sys/devices/system/cpu/online").expect("the world's CPUs").trim()).eq(online.trim());
    s.check("x", &1);
}

/// A build without the feature refuses the capture, having written nothing.
#[test]
#[cfg(not(feature = "capture_host"))]
fn capture_host_without_its_feature_exits_1_having_written_nothing() {
    let out = cargo_cleantest(&["cleantest", "capture-host"]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    expect(&text(&out.stderr)).contains_substring("needs `cargo-cleantest`'s feature `capture_host`");
}

/// The target directory this test binary was built in.
fn target_dir() -> PathBuf {
    let exe = env::current_exe().expect("the test binary");
    exe.ancestors().find(|a| a.join("CACHEDIR.TAG").is_file()).expect("the target directory").to_path_buf()
}

/// A site armed by a test is counted armed; one no test armed, and one no test hit, are listed.
#[test]
#[cfg_attr(miri, ignore = "names a site")]
fn coverage_counts_what_this_tests_worlds_armed_and_hit() {
    {
        let s = Scenario::from_yaml("world:\n  fs: { files: { /s: x } }\n  faults:\n    covcli.save: { fail: EIO }\nchecks: { x: 1 }");
        let w = s.world();
        let f = w.fs().open("/s", OpenOptions::new().read(true)).expect("open");
        let _ = w.at(sites::SAVE).sync_all(&f);
        s.check("x", &1);
    }
    {
        let w = SimWorld::new();
        w.fs().write("/s", "x").expect("written");
        expect(&w.at(sites::LOAD).read_to_string("/s").expect("read")).eq("x");
    }
    let target = target_dir();
    let out = cargo_cleantest(&["cleantest", "coverage", "--lib", "covcli", "--target-dir", &target.display().to_string()]);
    let stdout = text(&out.stdout);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    expect(&stdout).contains_substring("sites:\n  declared: { count: 3, calls: 3, points: 0 }\n");
    expect(&stdout).contains_substring("  hit: { count: 2, of: 3, never: [covcli.probe] }\n");
    expect(&stdout).contains_substring("  armed: { count: 1, of: 3, never: [covcli.load, covcli.probe] }\n");
    expect(&stdout).contains_substring("pairs:\n  reached: { count: 1, of: ");
    let unknown = cargo_cleantest(&["cleantest", "coverage", "--lib", "nolib", "--target-dir", &target.display().to_string()]);
    assert_eq!(unknown.status.code(), Some(1));
    expect(&text(&unknown.stderr)).contains_substring("no linked `sites!` table or driver catalogue declares a site or an entry of `nolib`");
}

#[test]
fn coverage_without_records_exits_1() {
    let empty = env::temp_dir().join(format!("cargo-cleantest-empty-{}", std::process::id()));
    let out = cargo_cleantest(&["cleantest", "coverage", "--lib", "covcli", "--target-dir", &empty.display().to_string()]);
    assert_eq!(out.status.code(), Some(1));
    expect(&text(&out.stderr)).contains_substring("no coverage record under");
}
