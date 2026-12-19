//! A device under the files: a sync that lies, a cache flush that fails and takes
//! every file on the device with it, and a filesystem that aborts, as each of ext4, xfs and
//! btrfs then answers.

use std::io::Write;

use cleantest_contract::{DirSync, SimWorld};
use worldports::{FileTimes, MapFlags, MsyncFlags, OpenOptions, Prot, prelude::*};

use crate::support::{caught, world_from};

/// Two filesystems on one drive's partitions and a third on another drive, with `faults`.
fn desk(fs_a: &str, faults: &str, name: &str) -> SimWorld {
    let yaml = format!(
        "
host:
  block:
    - {{ name: nvme0n1, size: 2GiB, partitions: [{{ size: 512MiB }}, {{ size: 512MiB }}] }}
    - {{ name: sda, size: 1GiB }}
  mounts:
    /a: {{ fs: {fs_a}, device: nvme0n1p1 }}
    /b: {{ fs: ext4, device: nvme0n1p2 }}
    /c: {{ fs: ext4, device: sda }}
faults: {faults}
"
    );
    world_from(&yaml, name).expect("the desk machine")
}

fn errno<T>(r: std::io::Result<T>) -> i32 {
    r.err().and_then(|e| e.raw_os_error()).unwrap_or(0)
}

/// Creates `path` holding `text`, durable with its name.
fn durable(w: &SimWorld, path: &str, text: &str) {
    let fs = w.fs();
    let mut f = fs.open(path, OpenOptions::new().create(true).write(true)).expect("create");
    f.write_all(text.as_bytes()).expect("write");
    fs.sync_all(&f).expect("fsync");
    let dir = path.rsplit_once('/').map_or("/", |(d, _)| if d.is_empty() { "/" } else { d });
    fs.sync_all(&fs.open_dir(dir).expect("open_dir")).expect("the name's sync");
}

fn read(w: &SimWorld, path: &str) -> String {
    w.fs().read_to_string(path).unwrap_or_else(|e| format!("errno {}", e.raw_os_error().unwrap_or(-1)))
}

/// A sync that lies answers `Ok` and makes nothing durable: the drive that acknowledges a flush
/// it did not make. The next honest sync covers the bytes.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_sync_that_lies_makes_nothing_durable() {
    // The file's first `fsync` is the one that makes it durable: the lie is the sync after it.
    for (point, nth) in [("fs.sync_all", 2), ("fs.sync_data", 1)] {
        let w = world_from(&format!("faults: {{ {point}: {{ lie: true, path: /log, nth: {nth} }} }}"), "lie").expect("a world");
        let fs = w.fs();
        durable(&w, "/log", "one");
        {
            let mut f = fs.open("/log", OpenOptions::new().append(true)).expect("open");
            f.write_all(b" two").expect("write");
            if point == "fs.sync_all" { fs.sync_all(&f) } else { fs.sync_data(&f) }.expect("the lie answers Ok");
        }
        assert!(w.journal().lines().iter().any(|l| l.contains("a lie: nothing made durable")), "{point}: journaled");
        w.machine().crash();
        assert_eq!(read(&w, "/log"), "one", "{point}: the lied-about bytes are lost");
        {
            let mut f = fs.open("/log", OpenOptions::new().append(true)).expect("open");
            f.write_all(b" three").expect("write");
            fs.sync_data(&f).expect("an honest sync");
        }
        w.machine().crash();
        assert_eq!(read(&w, "/log"), "one three", "{point}");
    }
}

/// A directory's sync that lies leaves the name pending: the crash reverts it.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_directory_sync_that_lies_leaves_the_name_pending() {
    let w = world_from("faults: { fs.sync_all: { lie: true, path: /d } }", "lie-dir").expect("a world");
    let fs = w.fs();
    fs.create_dir_all("/d").expect("mkdir");
    fs.sync_all(&fs.open_dir("/").expect("open_dir")).expect("the directory's own name");
    {
        let mut f = fs.open("/d/new", OpenOptions::new().create(true).write(true)).expect("create");
        f.write_all(b"x").expect("write");
        fs.sync_all(&f).expect("the file's sync");
        fs.sync_all(&fs.open_dir("/d").expect("open_dir")).expect("the lie answers Ok");
    }
    w.machine().crash();
    assert_eq!(errno(fs.metadata("/d/new")), libc::ENOENT);
}

/// `msync(MS_SYNC)` that lies records no image of the range.
#[test]
#[cfg_attr(miri, ignore = "real mappings")]
fn an_msync_that_lies_makes_nothing_durable() {
    let w = world_from("faults: { os.msync: { lie: true } }", "lie-msync").expect("a world");
    let (fs, os) = (w.fs(), w.os());
    durable(&w, "/m", &"o".repeat(4096));
    {
        let f = fs.open("/m", OpenOptions::new().read(true).write(true)).expect("open");
        let map = os.mmap_file(&f, 0, 4096, Prot::READ_WRITE, MapFlags::SHARED).expect("mmap_file");
        // SAFETY: the mapping is one writable page this test owns; the store is inside it.
        unsafe { map.as_ptr().write_bytes(b'n', 16) };
        os.msync(&map, 0..4096, MsyncFlags::SYNC).expect("the lie answers Ok");
    }
    w.machine().crash();
    assert_eq!(&read(&w, "/m")[..16], "o".repeat(16));
}

/// A failed flush answers `EIO` and takes the unflushed writes of every file on the device,
/// the other partition's too: their later syncs answer `Ok` and mean nothing. A file on
/// another drive keeps its bytes.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_failed_flush_drops_every_file_on_the_device() {
    let w = desk("ext4", "{ fs.sync_data: { flush: EIO, path: /a/log, nth: 1 } }", "flush");
    let fs = w.fs();
    for p in ["/a/log", "/a/snap", "/b/other", "/c/far"] {
        durable(&w, p, "old");
    }
    let open = |p: &str| fs.open(p, OpenOptions::new().write(true)).expect("open");
    let (log, snap, other, far) = (open("/a/log"), open("/a/snap"), open("/b/other"), open("/c/far"));
    for f in [&log, &snap, &other, &far] {
        fs.write_at(f, b"NEW", 0).expect("write");
    }
    assert_eq!(errno(fs.sync_data(&log)), libc::EIO);
    // No call on the others failed, and none will: each sync sends a new flush, which succeeds.
    for f in [&log, &snap, &other, &far] {
        fs.sync_data(f).expect("a later sync answers Ok");
    }
    // The filesystem did not abort: a new file is written and synced.
    durable(&w, "/a/after", "fine");
    drop((log, snap, other, far));
    assert!(w.journal().lines().iter().any(|l| l.contains("the flush failed: nvme0n1p1")));
    w.machine().crash();
    assert_eq!((read(&w, "/a/log"), read(&w, "/a/snap"), read(&w, "/b/other")), ("old".into(), "old".into(), "old".into()));
    assert_eq!(read(&w, "/c/far"), "NEW", "another drive has its own cache");
    assert_eq!(read(&w, "/a/after"), "fine");
}

/// `device:` narrows a failed flush to calls on that device's stack, and names a declared one.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_failed_flush_names_its_device() {
    let w = desk("ext4", "{ fs.sync_data: { flush: EIO, device: sda } }", "flush-device");
    let fs = w.fs();
    for p in ["/a/log", "/c/far"] {
        durable(&w, p, "old");
    }
    let a = fs.open("/a/log", OpenOptions::new().write(true)).expect("open");
    let c = fs.open("/c/far", OpenOptions::new().write(true)).expect("open");
    fs.write_at(&a, b"NEW", 0).expect("write");
    fs.sync_data(&a).expect("a file on another device syncs");
    fs.write_at(&c, b"NEW", 0).expect("write");
    assert_eq!(errno(fs.sync_data(&c)), libc::EIO);
    drop((a, c));
    w.machine().crash();
    assert_eq!((read(&w, "/a/log"), read(&w, "/c/far")), ("NEW".into(), "old".into()));

    for (fault, key) in [
        ("{ fs.sync_data: { flush: EIO, device: nvme9n1 } }", "world.faults.fs.sync_data.device"),
        ("{ fs.sync_data: { flush: ENOSPC } }", "world.faults.fs.sync_data.flush"),
        ("{ fs.write: { flush: EIO } }", "world.faults.fs.write.flush"),
        ("{ fs.sync_data: { flush: EIO, fail: EIO } }", "world.faults.fs.sync_data"),
        ("{ fs.sync_data: { fail: EIO, abort: true } }", "world.faults.fs.sync_data.abort"),
        ("{ fs.sync_data: { flush: EIO, dir_sync: lies } }", "world.faults.fs.sync_data.dir_sync"),
        ("{ fs.sync_data: { flush: EIO, abort: true, dir_sync: maybe } }", "world.faults.fs.sync_data.dir_sync"),
        ("{ fs.sync_data: { lie: false } }", "world.faults.fs.sync_data.lie"),
        ("{ fs.write: { lie: true } }", "world.faults.fs.write.lie"),
        ("{ fs.sync_data: { lie: true, fail: EIO } }", "world.faults.fs.sync_data"),
    ] {
        let yaml = format!("host: {{ block: [{{ name: sda }}] }}\nfaults: {fault}");
        let e = world_from(&yaml, "refused").map(drop).expect_err(fault).to_string();
        assert!(e.contains(key), "{fault}: {e}");
    }
}

/// After an abort each filesystem answers as it was measured to. ext4 and btrfs refuse every
/// call that changes them with `EROFS` and still read; xfs answers `EIO` to every call. The
/// other filesystems of the machine go on.
///
/// Doors: `fs.set_times`.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn an_aborted_filesystem_answers_as_its_kind() {
    for (kind, change, reads) in [("ext4", libc::EROFS, true), ("btrfs", libc::EROFS, true), ("xfs", libc::EIO, false)] {
        let w = desk(kind, "{ fs.sync_data: { flush: EIO, abort: true, path: /a/log } }", "abort");
        let fs = w.fs();
        durable(&w, "/a/log", "old");
        durable(&w, "/a/kept", "kept");
        durable(&w, "/b/other", "old");
        let log = fs.open("/a/log", OpenOptions::new().read(true).write(true)).expect("open");
        fs.write_at(&log, b"NEW", 0).expect("write");
        assert_eq!(errno(fs.sync_data(&log)), libc::EIO, "{kind}: the call the flush failed under");
        // Every call that changes the filesystem, on a path or a descriptor.
        assert_eq!(errno(fs.write("/a/new", "x")), change, "{kind}: write");
        assert_eq!(errno(fs.write_at(&log, b"x", 0)), change, "{kind}: write_at");
        assert_eq!(errno(fs.set_len(&log, 0)), change, "{kind}: set_len");
        assert_eq!(errno(fs.set_times(&log, FileTimes::NOW)), change, "{kind}: set_times");
        assert_eq!(errno(fs.rename("/a/kept", "/a/moved")), change, "{kind}: rename");
        assert_eq!(errno(fs.remove_file("/a/kept")), change, "{kind}: remove_file");
        assert_eq!(errno(fs.create_dir_all("/a/dir")), change, "{kind}: create_dir_all");
        assert_eq!(errno(fs.open("/a/kept", OpenOptions::new().write(true))), change, "{kind}: open for writing");
        assert_eq!(errno(fs.sync_data(&log)), change, "{kind}: the sync of a file with unwritten pages");
        // What only reads.
        assert_eq!(fs.read_to_string("/a/kept").is_ok(), reads, "{kind}: read");
        assert_eq!(fs.metadata("/a/kept").is_ok(), reads, "{kind}: metadata");
        // The filesystem beside it, on the same drive, goes on.
        fs.write("/b/other", "newer").expect("the other filesystem writes");
        drop(log);
        assert!(w.journal().lines().iter().any(|l| l.contains("(the filesystem aborted)")), "{kind}: journaled");
        // The next boot mounts it again, holding what was durable.
        w.machine().crash();
        assert_eq!((read(&w, "/a/log"), read(&w, "/a/kept")), ("old".into(), "kept".into()), "{kind}");
        fs.write("/a/new", "x").expect("the filesystem takes writes again");
    }
}

/// What a sync answers on an aborted filesystem when it has nothing of its own to write: `Ok`
/// on ext4, for a file and for a directory, having made nothing durable; the abort on xfs and
/// btrfs, where `dir_sync: lies` makes the directory's sync answer `Ok` the same way.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_sync_with_nothing_to_write_can_answer_ok_after_an_abort() {
    for (kind, dir_sync, file, dir) in [
        ("ext4", DirSync::Reports, 0, 0),
        ("btrfs", DirSync::Reports, libc::EROFS, libc::EROFS),
        ("btrfs", DirSync::Lies, libc::EROFS, 0),
        ("xfs", DirSync::Reports, libc::EIO, libc::EIO),
        ("xfs", DirSync::Lies, libc::EIO, 0),
    ] {
        let w = desk(kind, "{}", "abort-sync");
        let fs = w.fs();
        durable(&w, "/a/sealed", "sealed");
        // A name no directory sync has covered yet, then the filesystem's own commit fails.
        fs.hard_link("/a/sealed", "/a/published").expect("link");
        // Opened before the failure: xfs answers `EIO` to an open after it.
        let d = fs.open_dir("/a").expect("open_dir");
        let f = fs.open("/a/sealed", OpenOptions::new().read(true)).expect("open");
        w.machine().fail_commit("/a", dir_sync);
        assert_eq!(errno(fs.sync_all(&d)), dir, "{kind} {dir_sync:?}: the directory's sync");
        assert_eq!(errno(fs.sync_data(&f)), file, "{kind} {dir_sync:?}: the file's sync");
        drop((d, f));
        // Whatever the directory's sync answered, the name was never durable.
        w.machine().crash();
        assert_eq!(errno(fs.metadata("/a/published")), libc::ENOENT, "{kind} {dir_sync:?}");
        assert_eq!(read(&w, "/a/sealed"), "sealed");
    }
}

/// A device's flush can fail with no call of the process failing: the unflushed writes go, on
/// files and on the device's own node, and every later sync answers `Ok`.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_flush_can_fail_with_no_call_failing() {
    let w = desk("ext4", "{}", "fail-flush");
    let fs = w.fs();
    durable(&w, "/a/log", "old");
    let f = fs.open("/a/log", OpenOptions::new().write(true)).expect("open");
    let dev = fs.open("/dev/sda", OpenOptions::new().write(true)).expect("open");
    fs.write_at(&f, b"NEW", 0).expect("write");
    fs.write_at(&dev, b"raw", 0).expect("write");
    w.machine().fail_flush("nvme0n1");
    fs.sync_data(&f).expect("the sync answers Ok");
    // The other drive kept its cache: this flush makes the raw bytes durable.
    fs.sync_data(&dev).expect("flush");
    fs.write_at(&dev, b"RAW", 4096).expect("write");
    w.machine().fail_flush("sda");
    fs.sync_data(&dev).expect("the flush answers Ok");
    drop((f, dev));
    w.machine().crash();
    assert_eq!(read(&w, "/a/log"), "old");
    let raw = fs.read("/dev/sda").map(|b| (b[..3].to_vec(), b[4096..4099].to_vec())).expect("the device");
    assert_eq!(raw, (b"raw".to_vec(), vec![0; 3]));

    let said = caught(|| w.machine().fail_flush("nvme9n1"));
    assert!(said.contains("`nvme9n1` is no block device"), "{said}");
    assert_eq!(w.take_declined().len(), 1);
}

/// A clean reboot cannot write back what an aborted filesystem holds: it comes back as a crash
/// would leave it, while the filesystems beside it keep everything.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_reboot_writes_nothing_back_to_an_aborted_filesystem() {
    let w = desk("ext4", "{}", "abort-reboot");
    let fs = w.fs();
    durable(&w, "/a/log", "old");
    durable(&w, "/c/far", "old");
    fs.write("/c/far", "unsynced").expect("write");
    w.machine().fail_commit("/a", DirSync::Reports);
    assert_eq!(errno(fs.write("/a/log", "NEW")), libc::EROFS);
    w.machine().reboot();
    assert_eq!((read(&w, "/a/log"), read(&w, "/c/far")), ("old".into(), "unsynced".into()));
}
