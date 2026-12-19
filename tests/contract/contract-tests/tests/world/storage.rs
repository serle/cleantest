//! A declared machine's storage: block devices and the filesystems mounted on them, as
//! the files, the views and a crash answer them.

use std::io::{Read, Write};

use cleantest_contract::SimWorld;
use worldports::{OpenOptions, StatxMask, prelude::*};

use crate::support::world_from;

/// An `nvme` drive with two partitions, ext4 on a dm-crypt device over the first and xfs on the
/// second; btrfs on a second drive.
pub const DESK: &str = "
host:
  block:
    - name: nvme0n1
      model: Example SSD 2TB
      size: 4GiB
      fua: true
      physical_block: 4096
      atomic_write_max: 4096
      partitions: [{ size: 1GiB }, { size: 2GiB }]
    - name: dm-0
      dm: { target: crypt, over: [nvme0n1p1] }
    - name: sda
      size: 1GiB
      logical_block: 4096
  mounts:
    /var/lib/desk: { fs: ext4, device: dm-0, options: 'rw,noatime', dirs: [spx/ticks, books] }
    /var/lib/xfs: { fs: xfs, device: nvme0n1p2 }
    /srv: { fs: btrfs, device: sda }
    /run/desk: { type: tmpfs, size: 64MiB }
";

fn desk() -> SimWorld {
    world_from(DESK, "desk").expect("the desk machine")
}

/// A buffer a direct transfer takes: at a 4 KiB address.
#[repr(align(4096))]
struct Aligned([u8; 8192]);

fn errno<T>(r: std::io::Result<T>) -> i32 {
    r.err().and_then(|e| e.raw_os_error()).unwrap_or(0)
}

#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_mount_on_a_device_answers_as_its_filesystem() {
    let w = desk();
    let fs = w.fs();
    // The declared directories exist from the start.
    for dir in ["/var/lib/desk/spx/ticks", "/var/lib/desk/books", "/var/lib/xfs", "/srv"] {
        assert!(fs.metadata(dir).map(|m| m.kind).is_ok(), "{dir}");
    }
    fs.create_dir_all("/run/desk").expect("the tmpfs mount's point");
    for (path, magic) in [("/var/lib/desk/books", 0xef53_u64), ("/var/lib/xfs", 0x5846_5342), ("/srv", 0x9123_683e), ("/run/desk", 0x0102_1994)] {
        assert_eq!(fs.statfs(path).expect("statfs").fs_type, magic);
    }
    assert_eq!(fs.statfs("/var/lib/desk").expect("statfs").blocks, ((1 << 30) / 4096));
    // A file carries its filesystem's device: dm-0 is 253:0, the second partition 259:2.
    fs.write("/var/lib/desk/books/spx", "5000").expect("a file");
    fs.write("/var/lib/xfs/a", "x").expect("a file");
    fs.write("/srv/a", "b").expect("a file");
    assert_eq!(fs.metadata("/var/lib/desk/books/spx").expect("metadata").id.dev, libc::makedev(253, 0));
    assert_eq!(fs.metadata("/var/lib/xfs/a").expect("metadata").id.dev, libc::makedev(259, 2));
    let f = fs.open("/var/lib/desk/books/spx", OpenOptions::new().read(true)).expect("open");
    assert_eq!(fs.fstat(&f).expect("fstat").id.dev, libc::makedev(253, 0));
    let x = fs.statx(&f, StatxMask::MNT_ID | StatxMask::DIOALIGN).expect("statx");
    assert_eq!((x.dev, x.dio_offset_align, x.dio_mem_align), ((253, 0), 512, 512));
    // Its mount id is the one the mount table gives the mount.
    let info = fs.read_to_string("/proc/self/mountinfo").expect("mountinfo");
    let line = info.lines().find(|l| l.contains(" /var/lib/desk ")).expect("the mount's line");
    assert!(line.starts_with(&format!("{} ", x.mnt_id)), "{line}");
    assert!(line.contains("253:0 / /var/lib/desk rw,noatime - ext4 /dev/dm-0 rw"), "{line}");
    // btrfs gives its files an anonymous device, never the drive's own number.
    let b = fs.open("/srv/a", OpenOptions::new().read(true)).expect("open");
    let bx = fs.statx(&b, StatxMask::BASIC_STATS).expect("statx");
    assert_eq!(bx.dev.0, 0);
    assert_eq!(fs.metadata("/srv/a").expect("metadata").id.dev, libc::makedev(0, bx.dev.1));
}

#[test]
#[cfg_attr(miri, ignore = "real files")]
fn the_stack_under_a_mount_is_discovered_from_sysfs() {
    let w = desk();
    let fs = w.fs();
    let read = |p: &str| fs.read_to_string(p).unwrap_or_else(|e| format!("{p}: {e}"));
    // From a file's device number to the drive under it, as a program walks it.
    assert_eq!(fs.read_link("/sys/dev/block/253:0").expect("readlink"), std::path::Path::new("../../block/dm-0"));
    assert_eq!(read("/sys/dev/block/253:0/dm/name"), "dm-0\n");
    let slaves: Vec<String> = fs
        .read_dir("/sys/block/dm-0/slaves")
        .expect("slaves")
        .into_iter()
        .map(|e| e.name.to_string_lossy().into_owned())
        .collect();
    assert_eq!(slaves, vec!["nvme0n1p1".to_owned()]);
    assert_eq!(read("/sys/class/block/nvme0n1p1/partition"), "1\n");
    assert_eq!(read("/sys/block/nvme0n1/queue/write_cache"), "write back\n");
    assert_eq!(read("/sys/block/nvme0n1/queue/fua"), "1\n");
    assert_eq!(read("/sys/block/nvme0n1/queue/logical_block_size"), "512\n");
    assert_eq!(read("/sys/block/nvme0n1/queue/physical_block_size"), "4096\n");
    assert_eq!(read("/sys/block/nvme0n1/queue/atomic_write_max_bytes"), "4096\n");
    assert_eq!(read("/sys/block/sda/queue/logical_block_size"), "4096\n");
    assert_eq!(read("/sys/class/nvme/nvme0/model").trim_end(), "Example SSD 2TB");
    assert_eq!(read("/sys/module/nvme/parameters/poll_queues"), "0\n");
}

#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_block_device_opens_as_a_file_of_its_size() {
    let w = desk();
    let fs = w.fs();
    assert_eq!(fs.metadata("/dev/nvme0n1").expect("the drive's node").len, (4 << 30));
    assert_eq!(fs.metadata("/dev/nvme0n1p2").expect("a partition's node").len, (2 << 30));
    assert_eq!(fs.metadata("/dev/dm-0").expect("the dm device's node").len, (1 << 30));
    let names: Vec<String> = fs.read_dir("/dev").expect("/dev").into_iter().map(|e| e.name.to_string_lossy().into_owned()).collect();
    assert!(names.iter().any(|n| n == "nvme0n1p1"), "{names:?}");

    let mut buf = Aligned([0; 8192]);
    buf.0[..4096].fill(b'q');
    let dev = fs.open("/dev/nvme0n1p2", OpenOptions::new().read(true).write(true).custom_flags(libc::O_DIRECT)).expect("open direct");
    assert_eq!(fs.write_at(&dev, &buf.0[..4096], 8192).expect("a whole block"), 4096);
    // The device refuses what is not whole logical blocks: the length, the offset, the buffer.
    assert_eq!(errno(fs.write_at(&dev, &buf.0[..100], 0)), libc::EINVAL);
    assert_eq!(errno(fs.write_at(&dev, &buf.0[..512], 7)), libc::EINVAL);
    assert_eq!(errno(fs.write_at(&dev, &buf.0[1..513], 0)), libc::EINVAL);
    assert_eq!(errno(fs.read_at(&dev, &mut buf.0[..300], 0)), libc::EINVAL);
    // 512 bytes are a block of this drive, and not of one with 4 KiB logical blocks.
    assert_eq!(fs.write_at(&dev, &buf.0[..512], 512).expect("one 512-byte block"), 512);
    let sda = fs.open("/dev/sda", OpenOptions::new().read(true).write(true).custom_flags(libc::O_DIRECT)).expect("open direct");
    assert_eq!(errno(fs.write_at(&sda, &buf.0[..512], 0)), libc::EINVAL);
    assert_eq!(fs.write_at(&sda, &buf.0[..4096], 4096).expect("one 4 KiB block"), 4096);
    // A file on a filesystem refuses the same, by its device's block.
    let mut log = fs
        .open("/var/lib/desk/spx/ticks/0.log", OpenOptions::new().create(true).read(true).write(true).custom_flags(libc::O_DIRECT))
        .expect("a direct log");
    assert_eq!(errno(log.write(&buf.0[..100])), libc::EINVAL);
    log.write_all(&buf.0[..1024]).expect("two blocks at the cursor");
    assert_eq!(errno(log.read(&mut buf.0[..10])), libc::EINVAL);
    // A buffered descriptor takes any length.
    let mut plain = fs.open("/dev/nvme0n1p2", OpenOptions::new().read(true).write(true)).expect("open");
    plain.write_all(b"abc").expect("a buffered write");
}

/// A crash keeps a device's filesystem, and a device's own bytes, as it keeps the root's: what
/// was synced; a RAM-backed mount beside them is emptied.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_crash_keeps_what_a_device_holds() {
    let w = desk();
    let fs = w.fs();
    fs.create_dir_all("/run/desk").expect("the tmpfs mount's point");
    fs.write("/run/desk/pid", "1").expect("a tmpfs file");
    {
        let mut f = fs.open("/var/lib/desk/books/spx", OpenOptions::new().create(true).write(true)).expect("create");
        f.write_all(b"synced").expect("write");
        fs.sync_all(&f).expect("fsync");
        fs.sync_all(&fs.open_dir("/var/lib/desk/books").expect("open_dir")).expect("the name's sync");
        f.write_all(b" and not").expect("write");
        let mut buf = Aligned([0; 8192]);
        buf.0[..512].fill(b'd');
        let dev = fs.open("/dev/nvme0n1p2", OpenOptions::new().write(true).custom_flags(libc::O_DIRECT)).expect("open direct");
        fs.write_at(&dev, &buf.0[..512], 0).expect("a block");
        fs.sync_data(&dev).expect("the device's flush");
        fs.write_at(&dev, &buf.0[..512], 512).expect("a second block, never flushed");
        fs.write("/var/lib/desk/books/unsynced", "x").expect("a file no sync covered");
    }
    w.machine().crash();
    assert_eq!(fs.read_to_string("/var/lib/desk/books/spx").expect("the synced file"), "synced");
    assert_eq!(errno(fs.metadata("/var/lib/desk/books/unsynced")), libc::ENOENT);
    assert!(fs.metadata("/var/lib/desk/spx/ticks").map(|m| m.kind).is_ok());
    assert_eq!(errno(fs.metadata("/run/desk/pid")), libc::ENOENT);
    let mut dev = fs.open("/dev/nvme0n1p2", OpenOptions::new().read(true)).expect("open");
    let mut two = [0_u8; 1024];
    dev.read_exact(&mut two).expect("read");
    assert!(two[..512] == [b'd'; 512] && two[512..] == [0; 512], "the flushed block and no other");
    assert_eq!(fs.metadata("/dev/nvme0n1p2").expect("the node").len, (2 << 30));
}

#[test]
fn each_storage_refusal_names_its_key() {
    for (yaml, key) in [
        ("host: { block: [{ name: nvme0n1, logical_block: 1000 }] }", "block[0].logical_block"),
        ("host: { block: [{ name: nvme0n1, write_cache: maybe }] }", "block[0].write_cache"),
        ("host: { block: [{ name: sda, nvme: { poll_queues: 2 } }] }", "block[0].nvme"),
        ("host: { block: [{ name: dm-0, dm: { target: crypt, over: [sdz] } }] }", "block[0].dm.over"),
        ("host: { block: [{ name: sda }, { name: dm-0, fua: true, dm: { target: linear, over: [sda] } }] }", "block[1].fua"),
        ("host: { block: [{ name: sda }, { name: dm-0, dm: { target: raid, over: [sda] } }] }", "block[1].dm.target"),
        ("host: { mounts: { /data: { fs: ext4 } } }", "mounts[0].device"),
        ("host: { mounts: { /data: { fs: ext4, device: sda } } }", "mounts[0].device"),
        ("host: { mounts: { /data: { fs: zfs, device: sda } } }", "mounts./data.fs"),
        ("host: { mounts: { /data: { type: tmpfs, fs: ext4 } } }", "mounts./data"),
        ("host: { mounts: { /data: { size: 1GiB } } }", "mounts./data"),
        ("host: { mounts: { /data: { type: tmpfs, device: sda } } }", "mounts./data.device"),
        ("host: { block: [{ name: sda }], mounts: { /data: { fs: ext4, device: sda, dirs: [../up] } } }", "mounts./data.dirs"),
        (
            "host: { block: [{ name: sda }], mounts: { /a: { fs: ext4, device: sda }, /b: { fs: xfs, device: sda } } }",
            "mounts[1].device",
        ),
    ] {
        let e = world_from(yaml, "refused").map(drop).expect_err(yaml).to_string();
        assert!(e.contains(key), "{yaml}: {e}");
    }
}

/// On a device that writes whole units (`atomic_write_max`), a tear falls between two of them:
/// 1300 bytes of a torn write are two whole 512-byte blocks of the file. A device's own node
/// tears the same way.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_torn_write_keeps_whole_units_of_the_device() {
    let yaml = "
host:
  crash: { torn: true, torn_prefix: 1300 }
  block:
    - { name: nvme0n1, size: 1GiB, atomic_write_max: 512, partitions: [{ size: 512MiB }, { size: 256MiB }] }
    - { name: sda, size: 1GiB }
  mounts:
    /var/lib/desk: { fs: ext4, device: nvme0n1p1 }
    /srv: { fs: xfs, device: sda }
";
    let w = world_from(yaml, "torn-units").expect("a world");
    let fs = w.fs();
    for path in ["/var/lib/desk/log", "/srv/log"] {
        let mut f = fs.open(path, OpenOptions::new().create(true).write(true)).expect("create");
        f.write_all(&[b'a'; 4096]).expect("write");
        fs.sync_all(&f).expect("fsync");
        fs.sync_all(&fs.open_dir(path.trim_end_matches("/log")).expect("open_dir")).expect("the name's sync");
        fs.write_at(&f, &[b'b'; 4096], 100).expect("the last write");
    }
    {
        let dev = fs.open("/dev/nvme0n1p2", OpenOptions::new().write(true)).expect("open");
        fs.write_at(&dev, &[b'b'; 4096], 100).expect("the last write");
    }
    w.machine().crash();
    let kept = |path: &str| {
        let bytes = fs.read(path).expect("read");
        assert_eq!(bytes.len(), 4096, "{path}: the torn bytes are inside the synced file");
        bytes.iter().filter(|&&b| b == b'b').count()
    };
    // The file's blocks end at 512 and 1024: from offset 100, 924 bytes are whole blocks.
    assert_eq!(kept("/var/lib/desk/log"), 924);
    // A device that states no unit tears where the declaration says.
    assert_eq!(kept("/srv/log"), 1300);
    let mut dev = fs.open("/dev/nvme0n1p2", OpenOptions::new().read(true)).expect("open");
    let mut head = vec![0_u8; 4196];
    dev.read_exact(&mut head).expect("read");
    drop(dev);
    assert_eq!(head.iter().filter(|&&b| b == b'b').count(), 924);
    assert!(head[100..1024].iter().all(|&b| b == b'b') && head[1024..].iter().all(|&b| b == 0));
}

/// A clean reboot keeps a device's unflushed bytes, as it keeps a file's.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn a_reboot_keeps_a_devices_unflushed_writes() {
    let w = desk();
    let fs = w.fs();
    {
        let dev = fs.open("/dev/nvme0n1p2", OpenOptions::new().write(true)).expect("open");
        fs.write_at(&dev, b"unflushed", 0).expect("write");
        fs.write("/var/lib/desk/books/spx", "unsynced").expect("a file");
    }
    w.machine().reboot();
    let mut dev = fs.open("/dev/nvme0n1p2", OpenOptions::new().read(true)).expect("open");
    let mut head = [0_u8; 9];
    dev.read_exact(&mut head).expect("read");
    drop(dev);
    assert_eq!(&head, b"unflushed");
    assert_eq!(fs.read_to_string("/var/lib/desk/books/spx").expect("the file"), "unsynced");
    w.machine().crash();
    assert_eq!(fs.read_to_string("/var/lib/desk/books/spx").expect("the file"), "unsynced");
}
