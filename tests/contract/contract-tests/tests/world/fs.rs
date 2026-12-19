//! The files part and a shared region's answers. Dual: the directory, descriptor and filesystem
//! calls of `Fs`, each one generic check run as one test on `Host` (`_on_host`) and one on a test
//! world (`_on_sim`). `SimWorld` only, each saying why: the answers a test world gives the same on
//! every host, its journal, and what it refuses.

use std::{
    env,
    ffi::CString,
    fs::{self, File},
    io::{self, Read, Write},
    os::{
        fd::{AsFd, AsRawFd},
        unix::{ffi::OsStrExt, fs::symlink},
    },
    panic::{AssertUnwindSafe, catch_unwind},
    path::{Path, PathBuf},
    process, str,
    time::Duration,
};

use cleantest_contract::SimWorld;
use libc::{EEXIST, ENOENT, O_TMPFILE};
use worldports::{FallocateFlags, FileHandle, FileTimes, FlockOp, OfdLock, OpenOptions, PageSize, StatFlags, StatxMask, UnlinkFlags, WallClockId, XattrFlags, prelude::*};
use worldports_host::Host;

use crate::support::{RealDescriptors, ScratchDir, expect, world_from};

/// A shared-memory library's naming sequence, through whichever world: an unnamed file in a
/// directory, sized,
/// allocated, locked, given a name, made durable with the directory, read back by name.
///
/// Doors: `fs.create_dir_all`, `fs.open_dir`, `fs.open`, `fs.set_len`, `fs.fallocate`, `fs.flock`, `fs.ofd_lock`, `fs.ofd_query`, `fs.link_at`, `fs.sync_all`, `fs.sync_data`, `fs.fstat`, `fs.stat_at`, `fs.statx`, `fs.open_at`, `fs.xattr_set`, `fs.xattr_get`, `fs.hard_link`, `fs.read_link`, `fs.symlink_metadata`, `fs.unlink_at`, `fs.remove_dir`, `fs.real_path`.
fn names_a_block<W: World>(w: &W, dir: &Path) -> Vec<String> {
    let fs = w.fs();
    fs.create_dir_all(dir).expect("mkdir");
    let d = fs.open_dir(dir).expect("open_dir");
    let tmp = fs.open(dir, OpenOptions::new().read(true).write(true).custom_flags(O_TMPFILE)).expect("an O_TMPFILE file");
    fs.writer(&tmp).write_all(b"slot").expect("write");
    fs.set_len(&tmp, 8192).expect("set_len");
    fs.fallocate(&tmp, FallocateFlags::KEEP_SIZE, 0, 4096).expect("fallocate");
    fs.flock(&tmp, FlockOp::EXCLUSIVE | FlockOp::NONBLOCK).expect("flock");
    fs.ofd_lock(&tmp, &OfdLock::write(0, 4096)).expect("ofd_lock");
    let free = fs.ofd_query(&tmp, &OfdLock::read(0, 10)).expect("ofd_query");
    fs.link_at(&tmp, &d, "block-0").expect("link_at");
    fs.sync_all(&d).expect("a directory's fsync");
    fs.sync_data(&tmp).expect("fdatasync");
    let mut out = vec![];
    out.push(format!("fstat {:?}", fs.fstat(&tmp).map(|m| m.len)));
    out.push(format!("stat_at {:?}", fs.stat_at(&d, "block-0", StatFlags::empty()).map(|m| m.len)));
    out.push(format!("own lock {:?}", free.kind));
    let again = fs.open_at(&d, "block-0", OpenOptions::new().read(true)).expect("open_at");
    let mut head = [0u8; 4];
    fs.reader(&again).read_exact(&mut head).expect("read");
    out.push(format!("read back {:?}", str::from_utf8(&head)));
    // One file's identity three ways: by its name, by its descriptor, by `statx`'s device pair.
    let named = fs.stat_at(&d, "block-0", StatFlags::empty()).expect("stat_at").id;
    let held = fs.fstat(&again).expect("fstat").id;
    let packed = fs.statx(&again, StatxMask::INO).expect("statx").id();
    let other = fs.fstat(&d).expect("the directory's fstat").id;
    out.push(format!(
        "one file by name, descriptor and statx {}, the directory another {}",
        named == held && held == packed,
        other != named
    ));
    let mut v = [0u8; 4];
    let attr = fs
        .xattr_set(&again, c"user.cleantest", b"1", XattrFlags::CREATE)
        .and_then(|()| fs.xattr_get(&again, c"user.cleantest", &mut v));
    out.push(format!("xattr {:?}", attr.map(|n| v[..n].to_vec()).map_err(|e| e.raw_os_error())));
    fs.hard_link(dir.join("block-0"), dir.join("block-1")).expect("hard_link");
    symlink("block-1", fs.real_path(dir.join("alias")).expect("the world's real path")).expect("symlink");
    out.push(format!("read_link {:?}", fs.read_link(dir.join("alias"))));
    out.push(format!("symlink_metadata {:?}", fs.symlink_metadata(dir.join("alias")).map(|m| m.kind)));
    fs.unlink_at(&d, "alias", UnlinkFlags::empty()).expect("unlink alias");
    fs.unlink_at(&d, "block-1", UnlinkFlags::empty()).expect("unlink");
    fs.unlink_at(&d, "block-0", UnlinkFlags::empty()).expect("unlink");
    fs.create_dir_all(dir.join("sub")).expect("mkdir sub");
    fs.unlink_at(&d, "sub", UnlinkFlags::REMOVE_DIR).expect("rmdir");
    drop(d);
    fs.remove_dir(dir).expect("remove_dir");
    out
}

/// What every world answers to [`names_a_block`].
const NAMES_A_BLOCK: &[&str] = &[
    "fstat Ok(8192)",
    "stat_at Ok(8192)",
    "own lock Unlocked",
    "read back Ok(\"slot\")",
    "one file by name, descriptor and statx true, the directory another true",
    "xattr Ok([49])",
    "read_link Ok(\"block-1\")",
    "symlink_metadata Ok(Symlink)",
];

/// Whether the filesystem holding `dir` takes user attributes, asked of the kernel directly on a
/// file of its own: a configuration fact (tmpfs before 6.6, a filesystem mounted
/// `nouser_xattr`), so `Host`'s expected answer follows it.
fn user_xattrs(dir: &Path) -> bool {
    let probe = dir.join("xattr-probe");
    let f = File::create(&probe).expect("a probe file");
    // SAFETY: a valid descriptor this function owns, NUL-terminated name, and a 1-byte value.
    let r = unsafe { libc::fsetxattr(f.as_raw_fd(), c"user.cleantest-probe".as_ptr(), b"1".as_ptr().cast(), 1, 0) };
    drop(f);
    fs::remove_file(&probe).expect("the probe removed");
    r == 0
}

#[test]
#[cfg_attr(miri, ignore = "the day-1 calls are foreign calls (`linkat`, `fallocate`, `flock`, `fcntl`) Miri cannot make")]
fn names_a_block_on_host() {
    let dir = ScratchDir::new("cleantest-fs");
    fs::create_dir_all(dir.path()).expect("the scratch directory");
    let refused = format!("xattr Err(Some({}))", libc::EOPNOTSUPP);
    let supported = user_xattrs(dir.path());
    let want: Vec<&str> = NAMES_A_BLOCK.iter().map(|l| if l.starts_with("xattr ") && !supported { refused.as_str() } else { l }).collect();
    expect(&names_a_block(&Host, &dir.path().join("block"))).eq(want);
}

#[test]
#[cfg_attr(miri, ignore = "the day-1 calls are foreign calls (`linkat`, `fallocate`, `flock`, `fcntl`) Miri cannot make")]
fn names_a_block_on_sim() {
    expect(&names_a_block(&SimWorld::new(), Path::new("/var/lib/board"))).eq(NAMES_A_BLOCK);
}

/// A file's filesystem facts agree with each other however they are asked: `statfs` by path and
/// `fstatfs` by descriptor name one filesystem, `statx`'s size is the file's, and its unique mount
/// id is in the kernel's unique range (from 2^31).
///
/// Doors: `fs.write`, `fs.open`, `fs.statfs`, `fs.fstatfs`, `fs.statx`.
fn filesystem_facts<W: RealDescriptors>(w: &W, dir: &Path) -> Vec<String> {
    let fs = w.fs();
    fs.create_dir_all(dir).expect("mkdir");
    let path = dir.join("desk.toml");
    fs.write(&path, "pool = 2").expect("write");
    let f = fs.open(&path, OpenOptions::new().read(true)).expect("open");
    let by_path = fs.statfs(&path).expect("statfs");
    let by_fd = fs.fstatfs(&f).expect("fstatfs");
    let x = fs.statx(&f, StatxMask::BASIC_STATS | StatxMask::MNT_ID).expect("statx");
    let unique = fs.statx(&f, StatxMask::MNT_ID_UNIQUE).expect("statx").mnt_id;
    drop(f);
    fs.remove_file(&path).expect("remove_file");
    fs.remove_dir(dir).expect("remove_dir");
    vec![
        format!("one filesystem {}", by_path.fs_type == by_fd.fs_type && by_path.block_size == by_fd.block_size),
        format!("statx size {}", x.size),
        format!("unique mount id in range {}", unique >= 1 << 31),
    ]
}

/// What every world answers to [`filesystem_facts`].
const FILESYSTEM_FACTS: &[&str] = &["one filesystem true", "statx size 8", "unique mount id in range true"];

#[test]
#[cfg_attr(miri, ignore = "`fstatfs` and `statx` are foreign calls Miri cannot make")]
fn filesystem_facts_on_host() {
    let dir = ScratchDir::new("cleantest-fs-facts");
    expect(&filesystem_facts(&Host, dir.path())).eq(FILESYSTEM_FACTS);
}

#[test]
#[cfg_attr(miri, ignore = "`fstatfs` and `statx` are foreign calls Miri cannot make")]
fn filesystem_facts_on_sim() {
    expect(&filesystem_facts(&SimWorld::new(), Path::new("/etc"))).eq(FILESYSTEM_FACTS);
}

/// A test world's filesystem facts are its model's, the same on every host.
///
/// `SimWorld` only: on `Host` the facts are this machine's own, which no constant states; what
/// holds on both is [`filesystem_facts`].
#[test]
#[cfg_attr(miri, ignore = "`fstatfs` and `statx` are foreign calls Miri cannot make")]
fn a_test_worlds_filesystem_facts_are_the_models_on_every_host() {
    let w = SimWorld::new();
    w.fs().create_dir_all("/etc").expect("mkdir");
    w.fs().write("/etc/desk.toml", "pool = 2").expect("write");
    let f = w.fs().open("/etc/desk.toml", OpenOptions::new().read(true)).expect("open");
    let model = w.fs().statfs("/etc/desk.toml").expect("statfs");
    expect(&(model.fs_type, model.block_size, model.blocks, model.blocks_free)).eq((0x0102_1994, 4096, 65_536, 65_536));
    expect(&w.fs().fstatfs(&f).map(|s| s.fs_type)).ok(0x0102_1994);
    let x = w.fs().statx(&f, StatxMask::BASIC_STATS | StatxMask::MNT_ID).expect("statx");
    expect(&(x.dev, x.mnt_id, x.size)).eq(((0, 30), 30, 8));
    let u = w.fs().statx(&f, StatxMask::MNT_ID_UNIQUE).expect("statx");
    expect(&u.mnt_id).eq((1u64 << 31) + 30);
}

/// A test world has the model's tmpfs at `/dev/shm`, inside its own root.
///
/// `SimWorld` only: a world's root is the simulator's; on `Host` a path's real path is the path.
#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn dev_shm_is_the_model_tmpfs_mount_every_world_has() {
    let w = SimWorld::new();
    w.fs().write("/dev/shm/orders", "x").expect("a file under the model mount");
    expect(&w.fs().read_to_string("/dev/shm/orders")).ok("x");
    expect(
        &w.fs()
            .real_path("/dev/shm/orders")
            .expect("the world's real path")
            .starts_with(w.fs().real_path("/").expect("the world's real path")),
    )
    .eq(true);
}

/// A shared region's refusals are journaled by errno, after the call.
///
/// `SimWorld` only: `Host` keeps no journal. The answers themselves are the dual case
/// `parts::regions`.
#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn a_shared_regions_negative_answers_are_journaled_by_errno_after_the_call() {
    let w = SimWorld::new();
    expect(&w.shm().open("orders").map(drop).map_err(|e| e.raw_os_error())).err(Some(ENOENT));
    let r = w.shm().create("orders", 4096, PageSize::Base).expect("create");
    expect(&w.shm().create("orders", 4096, PageSize::Base).map(drop).map_err(|e| e.raw_os_error())).err(Some(EEXIST));
    w.shm().unlink("orders").expect("unlink");
    expect(&w.shm().unlink("orders").map_err(|e| e.raw_os_error())).err(Some(ENOENT));
    drop(r);
    expect(&w.journal().lines()).eq(vec![
        "shm.open orders ENOENT @0s".to_owned(),
        "shm.create orders 4096B Base @0s".to_owned(),
        "shm.create orders 4096B Base EEXIST @0s".to_owned(),
        "shm.unlink orders @0s".to_owned(),
        "shm.unlink orders ENOENT @0s".to_owned(),
        "shm.unmap orders @0s".to_owned(),
    ]);
}

/// A descriptor the world never made keeps the kernel's answer, journaled.
///
/// `SimWorld` only: "outside the world" and the journal are the simulator's; on `Host` every
/// descriptor is the kernel's.
#[test]
fn a_descriptor_outside_the_world_keeps_the_kernels_answer() {
    let w = SimWorld::new();
    let p: PathBuf = env::temp_dir();
    let f = File::open(&p).expect("the temp dir");
    expect(&w.fs().fstat(&f).is_ok()).eq(true);
    expect(&w.journal().lines().len()).eq(1);
}

// A file handle names a file by its filesystem, so the kernel may resolve one
// outside the world: a test world refuses that file as it refuses a path outside the world.

/// `name_to_handle_at(AT_FDCWD, path)`: the kernel's handle of `path`.
fn handle_of(path: &Path) -> FileHandle {
    handle_at(libc::AT_FDCWD, path.as_os_str().as_bytes(), 0)
}

/// `name_to_handle_at(dir, path, flags)`.
fn handle_at(dir: i32, path: &[u8], flags: i32) -> FileHandle {
    let c = CString::new(path).expect("a path");
    #[repr(C)]
    struct Buf {
        bytes: u32,
        kind: i32,
        f: [u8; 128],
    }
    let mut b = Buf { bytes: 128, kind: 0, f: [0; 128] };
    let mut mount_id = 0;
    // SAFETY: `c` is a NUL-terminated path; `b` is a `file_handle` with room for 128 bytes.
    let r = unsafe { libc::name_to_handle_at(dir, c.as_ptr(), (&raw mut b).cast(), &raw mut mount_id, flags) };
    assert_eq!(r, 0, "name_to_handle_at: {}", io::Error::last_os_error());
    FileHandle::new(b.kind, b.f[..b.bytes as usize].to_vec())
}

/// A test world declines a file handle the kernel resolves outside the world, as it refuses a
/// path outside it.
///
/// `SimWorld` only: declining is the simulator's; `Host` opens any file the kernel lets it.
///
/// Doors: `fs.open_by_handle_at`.
#[test]
#[cfg_attr(miri, ignore = "Miri does not support name_to_handle_at")]
fn a_handle_to_a_file_outside_the_world_is_declined() {
    let dir = Host.env().temp_dir().join(format!("cleantest-handle-{}", process::id()));
    Host.fs().create_dir_all(&dir).expect("a directory");
    let p = dir.join("outside");
    Host.fs().write(&p, "real").expect("a file");
    let h = handle_of(&p);
    let mount = Host.fs().open_dir(&dir).expect("the directory");
    let w = SimWorld::new();
    let got = catch_unwind(AssertUnwindSafe(|| w.fs().open_by_handle_at(&mount.as_fd(), &h, OpenOptions::new().read(true)).map(drop)));
    match got {
        // The kernel refused the unprivileged open (no `CAP_DAC_READ_SEARCH`): nothing was opened.
        Ok(Err(e)) => {
            expect(&e.raw_os_error()).eq(Some(libc::EPERM));
        }
        Ok(Ok(())) => panic!("a file outside the world was opened"),
        Err(e) => {
            let m = e.downcast_ref::<String>().cloned().unwrap_or_default();
            expect(&m).contains_substring("a file outside the test's world");
            expect(&w.take_declined().len()).eq(1);
        }
    }
    drop(w);
    Host.fs().remove_file(&p).expect("removed");
    Host.fs().remove_dir(&dir).expect("removed");
}

/// `ofd_query`'s EINVAL is misuse only (`l_pid` not zero, an unknown `op`), so a fault
/// naming it is refused when the world is built; ENOLCK, its environmental error, arms.
///
/// `SimWorld` only: faults are declared on a test world; `Host` has none.
#[test]
fn ofd_querys_einval_is_refused_as_misuse() {
    let e = world_from("faults: { fs.ofd_query: { fail: EINVAL } }", "ofd_query").map(drop).expect_err("refused").to_string();
    expect(&e).contains_substring("EINVAL has no condition ofd_query returns to a correct program");
    expect(&e).contains_substring("it returns: EINTR, ENOLCK");
    assert!(world_from("faults: { fs.ofd_query: { fail: ENOLCK, optional: true } }", "ofd_query").is_ok());
}

/// A test world dates its files by its own clock: a file it declares, makes or writes carries
/// the calendar time the world's clock had then, which is what `os.clock_gettime` reads, so a
/// SUT comparing a file's time with "now" sees the same answer on every host and on every run.
///
/// Doors: `os.clock_gettime`, `fs.writer`, `fs.set_times`.
#[test]
#[cfg_attr(miri, ignore = "Miri sets no file times")]
fn a_file_is_stamped_on_the_worlds_wall_clock() {
    let w = world_from("fs: { files: { /quotes/spx: \"4800\" } }", "fs-stamps").expect("world");
    let (fs, os) = (w.fs(), w.os());
    let stamp = |path: &str| {
        let f = fs.open(path, OpenOptions::new().read(true)).expect("open");
        fs.statx(&f, StatxMask::MTIME).expect("statx").mtime
    };
    let start = os.clock_gettime(WallClockId::Realtime);
    expect(&start.to_string().as_str()).eq("1970-01-01T00:00:00.000000000Z");
    expect(&stamp("/quotes/spx")).eq(start);

    w.clock().advance(Duration::from_secs(3600));
    let made = fs.open("/quotes/ndx", OpenOptions::new().write(true).create(true)).expect("create");
    expect(&stamp("/quotes/ndx")).eq(os.clock_gettime(WallClockId::Realtime));
    expect(&stamp("/quotes/spx")).eq(start);

    w.clock().advance(Duration::from_secs(60));
    fs.writer(&made).write_all(b"17000").expect("write");
    fs.write("/quotes/spx", "4801").expect("write");
    let now = os.clock_gettime(WallClockId::Realtime);
    expect(&now.to_string().as_str()).eq("1970-01-01T01:01:00.000000000Z");
    expect(&stamp("/quotes/ndx")).eq(now);
    expect(&stamp("/quotes/spx")).eq(now);

    // "Now" set by name is the same clock's: an hour on, not the host's calendar.
    w.clock().advance(Duration::from_secs(3600));
    fs.set_times(&made, FileTimes::NOW).expect("set_times");
    expect(&stamp("/quotes/ndx")).eq(os.clock_gettime(WallClockId::Realtime));
    expect(&stamp("/quotes/spx")).eq(now);
}
