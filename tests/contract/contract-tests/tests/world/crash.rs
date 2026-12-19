//! The crash model: what a sync made durable is read back after a crash, and what it did not is
//! lost; a range made durable is exactly that range; a name no directory sync made durable is
//! undone, and an unlink so undone gives back the same file;
//! a writeback error leaves the file's dirty pages lost, as Linux does; a torn crash keeps a prefix
//! of the last unsynced write; a second crash keeps what the first restored; and a clean reboot
//! loses none of what a crash does.

use std::{
    fs::{self},
    io::Write,
    os::unix::fs::MetadataExt,
};

use cleantest_contract::SimWorld;
use worldports::{MapFlags, MsyncFlags, OpenOptions, PageSize, Prot, prelude::*};

use crate::support::{caught, expect, world_from};

const PAGE: usize = 4096;

fn world() -> SimWorld {
    prepared(SimWorld::new())
}

/// `w` with `/d/a` holding `hello`, durable with its names.
fn prepared(w: SimWorld) -> SimWorld {
    w.fs().create_dir_all("/d").expect("mkdir");
    w.fs().write("/d/a", "hello").expect("a file");
    let f = w.fs().open("/d/a", OpenOptions::new().read(true)).expect("open");
    w.fs().sync_all(&f).expect("the file made durable");
    // Its name in `/d`, and `/d`'s own name in `/`: each made durable by its directory's sync.
    for dir in ["/d", "/"] {
        let d = w.fs().open_dir(dir).expect("open_dir");
        w.fs().sync_all(&d).expect("the names made durable");
    }
    w
}

fn read(w: &SimWorld, path: &str) -> String {
    w.fs().read_to_string(path).unwrap_or_else(|e| format!("errno {}", e.raw_os_error().unwrap_or(-1)))
}

/// A write then `fsync` is what the file holds after the crash.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_synced_write_survives_a_crash() {
    let w = world();
    {
        let mut f = w.fs().open("/d/a", OpenOptions::new().write(true).truncate(true)).expect("open");
        f.write_all(b"synced").expect("write");
        w.fs().sync_data(&f).expect("fdatasync");
    }
    w.machine().crash();
    expect(&read(&w, "/d/a")).eq("synced");
}

/// A write no sync covered is gone after the crash; the file is its last
/// durable image.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn an_unsynced_write_is_lost() {
    let w = world();
    w.fs().write("/d/a", "unsynced").expect("write");
    expect(&read(&w, "/d/a")).eq("unsynced");
    w.machine().crash();
    expect(&read(&w, "/d/a")).eq("hello");
}

/// `msync` of one page of a shared mapping makes that page durable
/// and only it.
#[test]
#[cfg_attr(miri, ignore = "real mappings")]
fn msync_makes_only_its_range_durable() {
    let w = world();
    let (fs, os) = (w.fs(), w.os());
    fs.write("/d/m", vec![b'o'; 2 * PAGE]).expect("a two-page file");
    {
        let f = fs.open("/d/m", OpenOptions::new().read(true).write(true)).expect("open");
        fs.sync_all(&f).expect("its old bytes durable");
        let m = os.mmap_file(&f, 0, 2 * PAGE, Prot::READ_WRITE, MapFlags::SHARED).expect("mmap_file");
        // SAFETY: the mapping is two writable pages of a file this test alone holds.
        unsafe { m.as_ptr().write_bytes(b'n', 2 * PAGE) };
        os.msync(&m, 0..PAGE, MsyncFlags::SYNC).expect("msync of page 0");
    }
    fs.sync_all(&fs.open_dir("/d").expect("open_dir")).expect("its name durable");
    w.machine().crash();
    let bytes = fs.read("/d/m").expect("read");
    expect(&(bytes.len(), bytes[0], bytes[PAGE - 1], bytes[PAGE], bytes[2 * PAGE - 1])).eq((2 * PAGE, b'n', b'n', b'o', b'o'));
}

/// A new file whose directory was never synced has no name after the
/// crash, even with its data synced; one whose directory was synced keeps it.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_name_without_its_directory_sync_is_reverted() {
    let w = world();
    let fs = w.fs();
    for name in ["/d/lost", "/d/kept"] {
        fs.write(name, "data").expect("write");
        fs.sync_all(&fs.open(name, OpenOptions::new().read(true)).expect("open")).expect("its data durable");
    }
    // The directory sync makes both names durable; the second batch has none.
    fs.sync_all(&fs.open_dir("/d").expect("open_dir")).expect("dir sync");
    fs.write("/d/late", "data").expect("write");
    fs.sync_all(&fs.open("/d/late", OpenOptions::new().read(true)).expect("open")).expect("its data durable");
    w.machine().crash();
    expect(&(read(&w, "/d/lost"), read(&w, "/d/kept"), read(&w, "/d/late"))).eq(("data".to_owned(), "data".to_owned(), "errno 2".to_owned()));
}

/// After an unlink, the name comes back, naming the same file (its inode),
/// with its durable bytes.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_pending_unlink_is_restored_to_the_same_file() {
    let w = world();
    let fs = w.fs();
    let ino = fs::metadata(fs.real_path("/d/a").expect("the world's real path")).expect("stat").ino();
    fs.remove_file("/d/a").expect("unlink");
    expect(&read(&w, "/d/a")).eq("errno 2");
    w.machine().crash();
    expect(&read(&w, "/d/a")).eq("hello");
    expect(&fs::metadata(fs.real_path("/d/a").expect("the world's real path")).expect("stat").ino()).eq(ino);
}

/// A rename no directory sync covered is undone: the old name back, the new one gone.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_pending_rename_is_reverted() {
    let w = world();
    w.fs().rename("/d/a", "/d/b").expect("rename");
    w.machine().crash();
    expect(&(read(&w, "/d/a"), read(&w, "/d/b"))).eq(("hello".to_owned(), "errno 2".to_owned()));
}

/// The crash is refused while the test process holds a resource the crash would wipe from under
/// it, naming the resource and where it was made.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_crash_is_refused_while_the_test_holds_a_resource() {
    let w = world();
    let held = w.fs().open("/d/a", OpenOptions::new().read(true)).expect("open");
    let m = w.os().mmap_anon(PAGE, Prot::READ, MapFlags::PRIVATE).expect("mmap_anon");
    caught(|| w.machine().crash());
    let declined: Vec<String> = w.take_declined().iter().map(ToString::to_string).collect();
    expect(&declined.len()).eq(1);
    expect(&declined[0]).contains_substring("`machine.crash`: the test process still maps");
    expect(&declined[0]).contains_substring("holds");
    expect(&declined[0]).contains_substring("crash.rs");
    drop((held, m));
    w.machine().crash();
    expect(&read(&w, "/d/a")).eq("hello");
}

/// RAM-backed state is wiped and the machine reboots: `/dev/shm` empty, a new `boot_id`, which
/// `/proc` shows too.
#[test]
#[cfg_attr(miri, ignore = "real shared memory")]
fn a_crash_wipes_shared_memory_and_reboots() {
    let w = world();
    drop(w.shm().create("ring", PAGE, PageSize::Base).expect("a region"));
    w.fs().write("/dev/shm/note", "ram").expect("a RAM file");
    let before = w.machine().boot_id();
    expect(&read(&w, "/proc/sys/kernel/random/boot_id").trim().to_owned()).eq(before.clone());
    w.machine().crash();
    let after = w.machine().boot_id();
    assert_ne!(before, after, "the boot id is the same after a crash");
    expect(&read(&w, "/proc/sys/kernel/random/boot_id").trim().to_owned()).eq(after);
    expect(&w.shm().open("ring").map(drop).map_err(|e| e.raw_os_error())).eq(Err(Some(libc::ENOENT)));
    expect(&read(&w, "/dev/shm/note")).eq("errno 2");
}

/// A writeback error marks the dirty pages clean (ext4 and btrfs): the failed sync
/// answers `EIO`, the file still reads the unsynced bytes, a retried sync answers `Ok` without
/// making them durable, and the crash leaves the durable image. A write after the error is the
/// SUT's again: its sync makes it durable.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_retried_sync_after_a_writeback_error_does_not_bring_the_bytes_back() {
    let w = prepared(world_from("faults: { fs.sync_data: { fail: EIO, nth: 1 } }", "writeback_error").expect("a world"));
    let fs = w.fs();
    fs.write("/d/a", "LOST!").expect("write");
    let f = fs.open("/d/a", OpenOptions::new().read(true)).expect("open");
    expect(&fs.sync_data(&f).map_err(|e| e.raw_os_error())).eq(Err(Some(libc::EIO)));
    expect(&read(&w, "/d/a")).eq("LOST!");
    expect(&fs.sync_data(&f).is_ok()).eq(true);
    drop(f);
    w.machine().crash();
    expect(&read(&w, "/d/a")).eq("hello");
    fs.write("/d/a", "again").expect("write after the error");
    let f = fs.open("/d/a", OpenOptions::new().read(true)).expect("open");
    expect(&fs.sync_data(&f).is_ok()).eq(true);
    drop(f);
    w.machine().crash();
    expect(&read(&w, "/d/a")).eq("again");
}

/// An error that is not a writeback error (`EINTR`) leaves the dirty pages: a retry makes them
/// durable.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_retried_sync_after_an_interrupt_keeps_the_bytes() {
    let w = prepared(world_from("faults: { fs.sync_data: { fail: EINTR, nth: 1 } }", "interrupted_sync").expect("a world"));
    let fs = w.fs();
    fs.write("/d/a", "kept").expect("write");
    let f = fs.open("/d/a", OpenOptions::new().read(true)).expect("open");
    expect(&fs.sync_data(&f).map_err(|e| e.raw_os_error())).eq(Err(Some(libc::EINTR)));
    expect(&read(&w, "/d/a")).eq("kept");
    expect(&fs.sync_data(&f).is_ok()).eq(true);
    drop(f);
    w.machine().crash();
    expect(&read(&w, "/d/a")).eq("kept");
}

/// `crash.torn` keeps a prefix of each file's last unsynced write: the declared
/// length, over the durable image.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_torn_crash_keeps_the_declared_prefix_of_the_last_write() {
    let w = prepared(world_from("host: { crash: { torn: true, torn_prefix: 3 } }", "torn").expect("a world"));
    {
        let mut f = w.fs().open("/d/a", OpenOptions::new().write(true)).expect("open");
        f.write_all(b"HELLO").expect("an earlier write, unsynced");
        w.fs().write_at(&f, b"WORLD!", 5).expect("the last write");
    }
    w.machine().crash();
    // The earlier write is lost whole; three bytes of the last one reached the disk.
    expect(&read(&w, "/d/a")).eq("helloWOR");
    // The tear is the crash's: the torn file is the durable image now, and a sync ends a
    // write's record, so a crash after it tears nothing.
    {
        let f = w.fs().open("/d/a", OpenOptions::new().write(true)).expect("open");
        w.fs().write_at(&f, b"J", 0).expect("write");
        w.fs().sync_data(&f).expect("fdatasync");
    }
    w.machine().crash();
    expect(&read(&w, "/d/a")).eq("JelloWOR");
}

/// Undeclared, the prefix's length is drawn from the world's seed: the same in every run of
/// one test, between nothing and the whole write.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_torn_crash_draws_its_prefix_from_the_seed() {
    let torn = |name: &str| {
        let w = prepared(world_from("host: { crash: { torn: true } }", name).expect("a world"));
        let mut lens = vec![];
        for round in 0..6 {
            {
                let f = w.fs().open("/d/a", OpenOptions::new().write(true)).expect("open");
                w.fs().write_at(&f, &[b'x'; 4000], 5).expect("the last write");
            }
            w.machine().crash();
            let after = read(&w, "/d/a");
            assert!(after.starts_with("hello") && after[5..].bytes().all(|b| b == b'x'), "round {round}: {after}");
            lens.push(after.len() - 5);
            w.fs().write("/d/a", "hello").expect("reset");
            let f = w.fs().open("/d/a", OpenOptions::new().read(true)).expect("open");
            w.fs().sync_all(&f).expect("fsync");
        }
        lens
    };
    let first = torn("torn-seed");
    assert!(first.iter().all(|&l| l <= 4000), "{first:?}");
    assert!(first.iter().any(|&l| l != first[0]), "each boot draws its own: {first:?}");
    assert_eq!(first, torn("torn-seed"), "one test, one seed, one answer");
    assert_ne!(first, torn("torn-other"), "another test draws another");
}

/// A prefix with nothing to tear is a declaration nobody uses: refused at load.
#[test]
fn a_torn_prefix_needs_a_torn_crash() {
    let e = world_from("host: { crash: { torn_prefix: 3 } }", "torn").map(drop).expect_err("refused").to_string();
    assert!(e.contains("crash.torn_prefix") && e.contains("torn: true"), "{e}");
    assert!(world_from("host: { crash: { torn: false } }", "untorn").is_ok());
}

/// What a crash restores is durable from there on: a second crash, with no sync between, keeps
/// it.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_second_crash_keeps_what_the_first_restored() {
    let w = world();
    w.fs().write("/d/a", "unsynced").expect("write");
    w.machine().crash();
    expect(&read(&w, "/d/a")).eq("hello");
    w.fs().write("/d/a", "again unsynced").expect("write");
    w.machine().crash();
    expect(&read(&w, "/d/a")).eq("hello");
}

/// A clean reboot writes back what a crash loses: unsynced bytes and names no directory sync
/// covered; it still wipes the RAM-backed state and starts a new boot.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_reboot_keeps_what_a_crash_loses() {
    let w = world();
    let boot = w.machine().boot_id();
    w.fs().write("/d/a", "unsynced").expect("write");
    w.fs().write("/d/new", "a new name").expect("create");
    w.fs().rename("/d/a", "/d/b").expect("rename");
    w.fs().write("/dev/shm/x", "ram").expect("a tmpfs file");
    w.machine().reboot();
    expect(&read(&w, "/d/b")).eq("unsynced");
    expect(&read(&w, "/d/new")).eq("a new name");
    expect(&w.fs().metadata("/d/a").is_err()).eq(true);
    expect(&w.fs().metadata("/dev/shm/x").is_err()).eq(true);
    assert_ne!(w.machine().boot_id(), boot, "a new boot");
    // It was all made durable: a crash straight after loses none of it.
    w.machine().crash();
    expect(&read(&w, "/d/b")).eq("unsynced");
    expect(&read(&w, "/d/new")).eq("a new name");
}

/// A page a writeback error dropped is in no page cache, so a reboot has nothing to write back
/// for it: the file keeps its durable bytes there, as after a crash.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_reboot_does_not_bring_back_what_a_writeback_error_dropped() {
    let w = prepared(world_from("faults: { fs.sync_data: { fail: EIO, nth: 1 } }", "reboot_lost").expect("a world"));
    {
        let mut f = w.fs().open("/d/a", OpenOptions::new().write(true)).expect("open");
        f.write_all(b"HELLO").expect("write");
        expect(&w.fs().sync_data(&f).is_err()).eq(true);
    }
    w.machine().reboot();
    expect(&read(&w, "/d/a")).eq("hello");
}

/// After a writeback error, a write through the world dirties the pages it touches again
/// (`fs.write` truncates and rewrites the whole file), so the next sync makes all of it
/// durable, as Linux does.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_sync_after_a_writeback_error_makes_the_rewritten_pages_durable() {
    let w = prepared(world_from("faults: { fs.sync_data: { fail: EIO, nth: 1 } }", "writeback_merge").expect("a world"));
    let fs = w.fs();
    fs.write("/d/a", "HELLO, WORLD").expect("write");
    let f = fs.open("/d/a", OpenOptions::new().read(true)).expect("open");
    expect(&fs.sync_data(&f).is_err()).eq(true);
    fs.write("/d/a", "jELLO, WORLD").expect("the file rewritten");
    expect(&fs.sync_data(&f).is_ok()).eq(true);
    drop(f);
    w.machine().crash();
    expect(&read(&w, "/d/a")).eq("jELLO, WORLD");
}
