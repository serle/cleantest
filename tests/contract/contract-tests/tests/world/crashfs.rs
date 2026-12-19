//! Recorded failures of real filesystems, replayed in the simulated machine: each test makes
//! the calls a recorded run made on ext4, xfs or btrfs with its device failing under it, and
//! checks the answers that run recorded, call by call, then what the filesystem held after the
//! power loss.
//!
//! The recordings were taken on Linux 7.0 with a device that records every write and flush
//! (dm-log-writes) and one that fails writes on demand (dm-flakey), each filesystem then
//! rebuilt at a marked point and mounted, as a reboot would. Two shapes were recorded:
//!
//! - **a name change confirmed under a failure**: a link, a rename or an unlink, then the
//!   device fails, then the directory's `fsync`, an `fdatasync`, and `futimens` with `fsync`;
//! - **a failed log**: a log written with `O_DIRECT` and a buffered file beside it, or a
//!   buffered overwrite of a synced range, with every write failing from some point on.
//!
//! A recorded run that could not be rebuilt (xfs after its shutdown held the rig) is replayed
//! for its answers only, and its test says so.

use std::io::Write;

use cleantest_contract::{DirSync, SimWorld};
use worldports::{FileTimes, OpenOptions, prelude::*};

use crate::support::world_from;

const EIO: i32 = libc::EIO;
const EROFS: i32 = libc::EROFS;
const BLOCK: usize = 512;

/// The recorded rig: one filesystem of `kind` on a 1 GiB device, with `faults`.
fn rig(kind: &str, faults: &str, name: &str) -> SimWorld {
    let yaml = format!(
        "
host:
  block: [{{ name: sda, size: 1GiB }}]
  mounts: {{ /mnt: {{ fs: {kind}, device: sda }} }}
faults: {faults}
"
    );
    world_from(&yaml, name).expect("the rig")
}

fn errno<T>(r: std::io::Result<T>) -> i32 {
    r.err().and_then(|e| e.raw_os_error()).unwrap_or(0)
}

/// A buffer a direct write takes: at a 4 KiB address.
#[repr(align(4096))]
struct Aligned([u8; 4096]);

/// Creates `path` holding `bytes`, durable with its name.
fn durable(w: &SimWorld, path: &str, bytes: &[u8]) {
    let fs = w.fs();
    let mut f = fs.open(path, OpenOptions::new().create(true).write(true)).expect("create");
    f.write_all(bytes).expect("write");
    fs.sync_all(&f).expect("fsync");
    fs.sync_all(&fs.open_dir("/mnt").expect("open_dir")).expect("the name's sync");
}

/// The name changes the recorded runs made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    /// A sealed `O_TMPFILE` file linked as `name`.
    Link,
    /// A temporary link renamed over `name`, which held a 4 KiB file.
    Rename,
    /// `name` unlinked.
    Unlink,
}

/// How the recorded run made the device's failure surface.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trigger {
    /// Another file's `fsync`, which failed.
    OtherFsync,
    /// The filesystem's own commit, with no other writer.
    OwnCommit,
}

/// What a recorded run answered: the directory's `fsync`, the `fdatasync`, and the confirm
/// (`futimens`, then `fsync`), each an errno or 0.
type Answers = (i32, i32, i32);

/// Makes `change` in `/mnt`, fails the device by `trigger`, then runs the step's syncs as the
/// recorded run did, crashes, and returns the answers and whether the change survived.
fn confirm_under_fault(kind: &str, change: Change, trigger: Trigger, dir_sync: DirSync, name: &str) -> (Answers, bool) {
    let lies = if dir_sync == DirSync::Lies { ", dir_sync: lies" } else { "" };
    let faults = match trigger {
        // The other file's first `fsync` is the one that makes it durable; its second fails.
        Trigger::OtherFsync => format!("{{ fs.sync_all: {{ flush: EIO, abort: true{lies}, path: /mnt/other, nth: 2 }} }}"),
        Trigger::OwnCommit => "{}".to_owned(),
    };
    let w = rig(kind, &faults, name);
    let fs = w.fs();
    durable(&w, "/mnt/other", b"other");
    if change != Change::Link {
        durable(&w, "/mnt/name", &[b'o'; 4096]);
    }
    let dir = fs.open_dir("/mnt").expect("open_dir");
    // The file the step confirms on: the one the name will name, or the directory for an unlink.
    let file = match change {
        Change::Link => {
            let mut tmp = fs.open("/mnt", OpenOptions::new().read(true).write(true).custom_flags(libc::O_TMPFILE)).expect("an O_TMPFILE file");
            tmp.write_all(b"sealed").expect("write");
            fs.sync_all(&tmp).expect("sealed");
            fs.link_at(&tmp, &dir, "name").expect("linkat");
            Some(tmp)
        }
        Change::Rename => {
            durable(&w, "/mnt/tmp", b"sealed");
            let f = fs.open("/mnt/tmp", OpenOptions::new().read(true)).expect("open");
            fs.rename("/mnt/tmp", "/mnt/name").expect("renameat");
            Some(f)
        }
        Change::Unlink => {
            fs.remove_file("/mnt/name").expect("unlinkat");
            None
        }
    };
    match trigger {
        Trigger::OtherFsync => {
            let mut other = fs.open("/mnt/other", OpenOptions::new().write(true)).expect("open");
            other.write_all(b"more").expect("write");
            assert_ne!(errno(fs.sync_all(&other)), 0, "the other file's fsync fails");
        }
        Trigger::OwnCommit => w.machine().fail_commit("/mnt", dir_sync),
    }
    // The device is healed here in the recorded run; the filesystem stays as the failure left it.
    let dir_fsync = errno(fs.sync_all(&dir));
    let (fdatasync, confirm) = match &file {
        Some(f) => (errno(fs.sync_data(f)), errno(fs.set_times(f, FileTimes::NOW).and_then(|()| fs.sync_all(f)))),
        None => (errno(fs.sync_data(&dir)), errno(fs.set_times(&dir, FileTimes::NOW).and_then(|()| fs.sync_all(&dir)))),
    };
    drop((dir, file));
    w.machine().crash();
    let now = fs.read("/mnt/name");
    let survived = match change {
        Change::Link | Change::Rename => now.as_deref().ok() == Some(&b"sealed"[..]),
        Change::Unlink => now.is_err(),
    };
    if !survived && change != Change::Link {
        assert_eq!(now.expect("the old file").len(), 4096, "the old 4 KiB file is there");
    }
    ((dir_fsync, fdatasync, confirm), survived)
}

/// ext4, the failure surfacing at another file's `fsync` or at the journal's own commit: the
/// directory's `fsync` and the `fdatasync` answered success, the confirm `EROFS`, and the name
/// change was lost. The two successes are why a name change is confirmed by a call that opens
/// a journal handle.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn ext4_confirms_a_lost_name_change_only_by_futimens() {
    for trigger in [Trigger::OtherFsync, Trigger::OwnCommit] {
        for change in [Change::Link, Change::Rename, Change::Unlink] {
            let (answers, survived) = confirm_under_fault("ext4", change, trigger, DirSync::Reports, "pc-ext4");
            assert_eq!(answers, (0, 0, EROFS), "{change:?} {trigger:?}");
            assert!(!survived, "{change:?} {trigger:?}: the change is lost");
        }
    }
}

/// btrfs, the failure surfacing at another file's `fsync`: all three answered `EROFS`, and the
/// name change was lost, and reported.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn btrfs_reports_a_lost_name_change_at_every_sync() {
    for change in [Change::Link, Change::Rename, Change::Unlink] {
        let (answers, survived) = confirm_under_fault("btrfs", change, Trigger::OtherFsync, DirSync::Reports, "pc-btrfs");
        assert_eq!(answers, (EROFS, EROFS, EROFS), "{change:?}");
        assert!(!survived, "{change:?}: the change is lost");
    }
}

/// btrfs with no other writer: it committed after the device was healed, every sync answered
/// success, and the change was there. Nothing failed, so the replay declares no fault.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn btrfs_with_no_failure_keeps_the_name_change() {
    for change in [Change::Link, Change::Unlink] {
        let w = rig("btrfs", "{}", "pc-btrfs-nox");
        let fs = w.fs();
        durable(&w, "/mnt/name-old", &[b'o'; 4096]);
        let dir = fs.open_dir("/mnt").expect("open_dir");
        let file = if change == Change::Link {
            let mut tmp = fs.open("/mnt", OpenOptions::new().read(true).write(true).custom_flags(libc::O_TMPFILE)).expect("an O_TMPFILE file");
            tmp.write_all(b"sealed").expect("write");
            fs.sync_all(&tmp).expect("sealed");
            fs.link_at(&tmp, &dir, "name").expect("linkat");
            Some(tmp)
        } else {
            fs.remove_file("/mnt/name-old").expect("unlinkat");
            None
        };
        fs.sync_all(&dir).expect("the directory's fsync");
        match &file {
            Some(f) => {
                fs.sync_data(f).expect("fdatasync");
                fs.set_times(f, FileTimes::NOW).and_then(|()| fs.sync_all(f)).expect("the confirm");
            }
            None => fs.set_times(&dir, FileTimes::NOW).and_then(|()| fs.sync_all(&dir)).expect("the confirm"),
        }
        drop((dir, file));
        w.machine().crash();
        match change {
            Change::Link => assert_eq!(fs.read("/mnt/name").expect("the name"), b"sealed"),
            _ => assert!(fs.metadata("/mnt/name-old").is_err(), "the unlinked name is gone"),
        }
    }
}

/// xfs, the failure surfacing at another file's `fsync` (a link): the directory's `fsync`
/// answered success, the `fdatasync` and the confirm `EIO`. The recorded run was not rebuilt
/// (the shut-down xfs held the rig), so only the answers are the recording's; that the name is
/// lost is the model's.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn xfs_answers_a_directory_sync_ok_after_its_shutdown() {
    let (answers, survived) = confirm_under_fault("xfs", Change::Link, Trigger::OtherFsync, DirSync::Lies, "pc-xfs");
    assert_eq!(answers, (0, EIO, EIO));
    assert!(!survived);
}

/// What the recorded run of a direct log and a buffered file answered, in order: the direct
/// write, the log's `fdatasync`, the buffered file's `fdatasync`, a sync after the device was
/// healed, and a write after it.
type Poisoned = [i32; 5];

/// A log written with `O_DIRECT` and a buffered file beside it; every write fails from the
/// log's second block on. `abort_at` is the call the filesystem's abort surfaced under: the
/// log's `fdatasync` (ext4, xfs) or the buffered file's (btrfs). Returns the answers, and after
/// the crash the log's length and the buffered file's.
fn poisoned_log(kind: &str, abort_at: &str, name: &str) -> (Poisoned, u64, u64) {
    let (log_sync, file_sync) = if abort_at == "log" {
        ("{ flush: EIO, abort: true, path: /mnt/log, nth: 2 }", "{ fail: EIO, path: /mnt/never, optional: true }")
    } else {
        ("{ fail: EIO, path: /mnt/log, nth: 2 }", "{ flush: EIO, abort: true, path: /mnt/file }")
    };
    let faults = format!("{{ fs.file.write_all: {{ fail: EIO, path: /mnt/log, nth: 2 }}, fs.sync_data: [{log_sync}, {file_sync}] }}");
    let w = rig(kind, &faults, name);
    let fs = w.fs();
    for path in ["/mnt/log", "/mnt/file"] {
        let f = fs.open(path, OpenOptions::new().create(true).write(true)).expect("create");
        fs.sync_all(&f).expect("fsync");
    }
    fs.sync_all(&fs.open_dir("/mnt").expect("open_dir")).expect("the names' sync");
    let block = Aligned([b'r'; 4096]);
    let mut log = fs.open("/mnt/log", OpenOptions::new().write(true).custom_flags(libc::O_DIRECT)).expect("the direct log");
    let mut file = fs.open("/mnt/file", OpenOptions::new().write(true)).expect("the buffered file");
    log.write_all(&block.0[..BLOCK]).expect("the first block");
    fs.sync_data(&log).expect("the first block's fdatasync");
    file.write_all(b"buffered, never synced").expect("a buffered write");
    // The device fails every write from here.
    let answers = [
        errno(log.write_all(&block.0[..BLOCK])),
        errno(fs.sync_data(&log)),
        errno(fs.sync_data(&file)),
        // The device is healed here.
        errno(fs.sync_data(&file)),
        errno(file.write_all(b"more")),
    ];
    drop((log, file));
    w.machine().crash();
    let len = |p: &str| fs.metadata(p).map_or(u64::MAX, |m| m.len);
    (answers, len("/mnt/log"), len("/mnt/file"))
}

/// ext4: the direct write and its `fdatasync` answered `EIO`; the next call, the buffered
/// file's `fdatasync`, answered `EROFS` (the failed flush was the journal's, and ext4 aborted
/// it), and every later call failed, after the device was healed too. The log held its first,
/// synced block only.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn ext4_aborts_its_journal_under_a_failed_log() {
    let (answers, log, _) = poisoned_log("ext4", "log", "poison-ext4");
    assert_eq!(answers, [EIO, EIO, EROFS, EROFS, EROFS]);
    assert_eq!(log, BLOCK as u64, "the first, synced block only");
}

/// xfs: every call answered `EIO` from the fault on, after healing too: xfs shut itself down.
/// The recorded run was not rebuilt, so what the log held is the model's answer.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn xfs_shuts_down_under_a_failed_log() {
    let (answers, log, _) = poisoned_log("xfs", "log", "poison-xfs");
    assert_eq!(answers, [EIO, EIO, EIO, EIO, EIO]);
    assert_eq!(log, BLOCK as u64);
}

/// btrfs: the direct write, its `fdatasync` and the buffered file's `fdatasync` answered `EIO`;
/// after healing, the next syncs answered `EROFS`: btrfs aborted its transaction and went
/// read-only. The log held its first, synced block only, and the buffered file was empty.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn btrfs_aborts_its_transaction_under_a_failed_log() {
    let (answers, log, file) = poisoned_log("btrfs", "file", "poison-btrfs");
    assert_eq!(answers, [EIO, EIO, EIO, EROFS, EROFS]);
    assert_eq!((log, file), (BLOCK as u64, 0), "the first, synced block only; the buffered file empty");
}

/// ext4 and btrfs, a buffered overwrite of an allocated, synced range: `fdatasync` answered
/// `EIO`; after healing, the same `fdatasync` again answered success, and a new file on the
/// same filesystem synced successfully. None of the overwrite's bytes survived, though the
/// second sync reported success.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_retried_sync_of_a_failed_overwrite_answers_ok_and_means_nothing() {
    for kind in ["ext4", "btrfs"] {
        let w = rig(kind, "{ fs.sync_data: { fail: EIO, path: /mnt/file, nth: 1 } }", "poison-overwrite");
        let fs = w.fs();
        durable(&w, "/mnt/file", &[b'o'; 8192]);
        let f = fs.open("/mnt/file", OpenOptions::new().write(true)).expect("open");
        fs.write_at(&f, &[b'N'; 8192], 0).expect("the overwrite");
        assert_eq!(errno(fs.sync_data(&f)), EIO, "{kind}");
        // The device is healed here.
        fs.sync_data(&f).expect("the same fdatasync again answers success");
        durable(&w, "/mnt/new", b"new");
        drop(f);
        w.machine().crash();
        assert_eq!(fs.read("/mnt/file").expect("the file"), vec![b'o'; 8192], "{kind}: none of the overwrite's bytes");
        assert_eq!(fs.read("/mnt/new").expect("the new file"), b"new", "{kind}");
    }
}
