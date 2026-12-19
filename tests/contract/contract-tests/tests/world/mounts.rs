//! Real mounts: a declared path on a real ext4 or hugetlbfs. The refusals run
//! everywhere; a case on a real filesystem needs the workspace's `real_mounts:` root of its type
//! (`world.real_mount.ext4`, `world.real_mount.hugetlbfs`) and is ignored otherwise: run it with
//! `--run-ignored only` on a host whose `.config/cleantest.yaml` names one.

use std::{fs, io::Write, os::unix::fs::MetadataExt, path::Path};

use cleantest_contract::SimWorld;
use worldports::{OpenOptions, prelude::*};

use crate::support::{caught, expect, world_from};

/// `EXT4_SUPER_MAGIC`.
const EXT4: u64 = 0xEF53;

fn refusal(yaml: &str) -> String {
    world_from(yaml, "mounts").err().map(|e| e.to_string()).unwrap_or_default()
}

#[test]
fn a_real_mount_out_of_its_place_is_refused_at_load() {
    for (yaml, says) in [
        ("fs: { mounts: { var/lib/desk: { real: ext4 } } }", "world.fs.mounts.var/lib/desk: `var/lib/desk` is not absolute"),
        (
            "fs: { mounts: { /proc/desk: { real: ext4 } } }",
            "world.fs.mounts./proc/desk: `/proc/desk` is not a path a real mount may take",
        ),
        (
            "fs: { mounts: { /dev/shm/desk: { real: ext4 } } }",
            "world.fs.mounts./dev/shm/desk: `/dev/shm/desk` is not a path a real mount may take",
        ),
        (
            "fs: { mounts: { /var/lib: { real: ext4 }, /var/lib/desk: { real: ext4 } } }",
            "world.fs.mounts./var/lib/desk: `/var/lib/desk` is inside the real mount `/var/lib`",
        ),
        (
            "fs: { files: { /dev/hugepages/desk/a: x }, mounts: { /dev/hugepages/desk: { real: hugetlbfs } } }",
            "world.fs.files: `/dev/hugepages/desk/a` is under the real hugetlbfs `/dev/hugepages/desk`",
        ),
        ("fs: { mounts: { /var/lib/desk: { real: tmpfs } } }", "unknown variant `tmpfs`, expected `ext4` or `hugetlbfs`"),
        ("fs: { mounts: { /var/lib/desk: tmpfs } }", "invalid type"),
    ] {
        expect(&refusal(yaml)).contains_substring(says);
    }
}

fn desk(name: &str) -> SimWorld {
    world_from("fs: { mounts: { /var/lib/desk: { real: ext4 } }, files: { /var/lib/desk/seed: ab } }", name).expect("a host whose `real_mounts.ext4` is a writable ext4")
}

#[test]
#[ignore = "requires world.real_mount.ext4"]
fn a_file_under_a_real_ext4_is_on_it_and_answers_as_it() {
    let w = desk("mounts-answers");
    let real = w.fs().real_path("/var/lib/desk/seed").expect("the world's real path");
    expect(&fs::read_to_string(&real).expect("the declared file, on the real filesystem")).eq("ab".to_owned());
    expect(&real.to_string_lossy().contains("/fs/var/lib/desk/seed")).eq(true);
    expect(&w.fs().statfs("/var/lib/desk").map(|s| s.fs_type)).ok(EXT4);
    let f = w.fs().open("/var/lib/desk/seed", OpenOptions::new().read(true)).expect("open");
    expect(&w.fs().fstatfs(&f).map(|s| s.fs_type)).ok(EXT4);
    // An undeclared path stays the model's.
    w.fs().write("/desk.toml", "x").expect("an ordinary file");
    expect(&w.fs().statfs("/desk.toml").map(|s| s.fs_type)).ok(0x0102_1994);
    // The journal names the SUT's path, never the real one.
    let lines = w.journal().lines();
    expect(&lines.iter().any(|l| l.contains("statfs /var/lib/desk"))).eq(true);
    expect(&lines.iter().any(|l| l.contains("fstatfs /var/lib/desk/seed"))).eq(true);
}

/// Synced bytes survive, unsynced ones go and an unsynced name is reverted on a real ext4: the
/// crash model's pending link lives on the same filesystem, so a reverted unlink gives back the same inode.
#[test]
#[ignore = "requires world.real_mount.ext4"]
fn the_crash_model_holds_on_a_real_ext4() {
    let w = desk("mounts-crash");
    let f = w.fs().open("/var/lib/desk/seed", OpenOptions::new().read(true).write(true)).expect("open");
    w.fs().sync_all(&f).expect("made durable");
    let d = w.fs().open_dir("/var/lib/desk").expect("open_dir");
    w.fs().sync_all(&d).expect("its name made durable");
    let ino = fs::metadata(w.fs().real_path("/var/lib/desk/seed").expect("the world's real path")).expect("stat").ino();
    let mut g = w.fs().open("/var/lib/desk/seed", OpenOptions::new().append(true)).expect("open");
    g.write_all(b"cd").expect("an unsynced write");
    w.fs().write("/var/lib/desk/new", "x").expect("a name never synced");
    w.fs().remove_file("/var/lib/desk/seed").expect("an unlink never synced");
    drop((f, g, d));
    w.machine().crash();
    expect(&w.fs().read_to_string("/var/lib/desk/seed").expect("the unlink reverted")).eq("ab".to_owned());
    expect(&fs::metadata(w.fs().real_path("/var/lib/desk/seed").expect("the world's real path")).expect("stat").ino()).eq(ino);
    expect(&w.fs().metadata("/var/lib/desk/new").is_err()).eq(true);
}

#[test]
#[ignore = "requires world.real_mount.ext4"]
fn a_passing_tests_real_directory_is_removed_at_its_end() {
    let w = desk("mounts-pass");
    let real = w.fs().real_path("/var/lib/desk").expect("the world's real path");
    let test_dir = real.ancestors().nth(4).expect("<slug>-<n> above fs/var/lib/desk").to_path_buf();
    expect(&test_dir.is_dir()).eq(true);
    drop(w);
    expect(&Path::new(&test_dir).exists()).eq(false);
}

/// A failing test's files stay on the real filesystem, renamed whole into `kept/` (so every inode
/// number is the one the test failed on), and `mounts.yaml` beside the world's evidence says where.
#[test]
#[ignore = "requires world.real_mount.ext4"]
fn a_failing_tests_real_directory_is_kept_with_its_inodes() {
    let mut seen = None;
    let _ = caught(|| {
        let w = desk("mounts-kept");
        let real = w.fs().real_path("/var/lib/desk/seed").expect("the world's real path");
        seen = Some((real.clone(), fs::metadata(&real).expect("stat").ino()));
        panic!("the test fails");
    });
    let (real, ino) = seen.expect("the world was built");
    let slug = real.ancestors().nth(5).and_then(Path::file_name).expect("<slug>-<n>").to_owned();
    let user = real.ancestors().nth(7).expect("cleantest-<uid>");
    let kept = user.join("kept").join(&slug).join("fs/var/lib/desk/seed");
    expect(&fs::metadata(&kept).map(|m| m.ino()).ok()).eq(Some(ino));
    expect(&real.exists()).eq(false);
}

/// A real hugetlbfs answers as the kernel's (its magic, its page size as the block size), and a
/// crash empties it, as it empties every RAM-backed filesystem.
#[test]
#[ignore = "requires world.real_mount.hugetlbfs"]
fn a_file_under_a_real_hugetlbfs_answers_as_it_and_a_crash_empties_it() {
    let w = world_from("fs: { mounts: { /dev/hugepages/desk: { real: hugetlbfs } } }", "mounts-huge").expect("a host whose `real_mounts.hugetlbfs` is a writable hugetlbfs");
    let s = w.fs().statfs("/dev/hugepages/desk").expect("statfs");
    expect(&s.fs_type).eq(0x9584_58f6_u64);
    let f = w
        .fs()
        .open("/dev/hugepages/desk/ring", OpenOptions::new().read(true).write(true).create(true))
        .expect("a huge-page file");
    w.fs().set_len(&f, s.block_size).expect("one real huge page");
    expect(&w.fs().fstatfs(&f).map(|t| t.block_size)).ok(s.block_size);
    drop(f);
    w.machine().crash();
    expect(&w.fs().metadata("/dev/hugepages/desk/ring").is_err()).eq(true);
}
