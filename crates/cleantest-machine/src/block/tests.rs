//! Tests of the block devices' numbering, stacking and sysfs views, and of the mounts on them.

use crate::{
    machine::Machine,
    mounts::{BTRFS_MAGIC, EXT4_MAGIC},
    projections::{ProcessView, Projection},
    spec::{BlockSpec, CrashSpec, DmSpec, DmTarget, MachineSpec, MountKind, MountSpec, PartitionSpec, SpecError, WriteCache},
};

/// An nvme drive with two partitions, a dm-crypt device over the first, and ext4 on that.
fn spec() -> MachineSpec {
    let block = vec![
        BlockSpec {
            model: Some("Example SSD 2TB".into()),
            firmware: Some("sim-1".into()),
            size: Some(4 << 30),
            fua: true,
            physical_block: 4096,
            atomic_write_max: 4096,
            partitions: vec![PartitionSpec { name: None, size: 1 << 30 }, PartitionSpec { name: None, size: 2 << 30 }],
            ..BlockSpec::named("nvme0n1")
        },
        BlockSpec {
            dm: Some(DmSpec {
                target: DmTarget::Crypt,
                over: vec!["nvme0n1p1".into()],
            }),
            ..BlockSpec::named("dm-0")
        },
        BlockSpec {
            write_cache: WriteCache::WriteThrough,
            ..BlockSpec::named("sda")
        },
    ];
    let mounts = vec![
        MountSpec {
            device: Some("dm-0".into()),
            options: Some("rw,noatime,lazytime".into()),
            ..MountSpec::at("/var/lib/desk", MountKind::Ext4)
        },
        MountSpec {
            device: Some("sda".into()),
            ..MountSpec::at("/srv", MountKind::Btrfs)
        },
    ];
    MachineSpec {
        block,
        mounts,
        ..MachineSpec::default()
    }
}

fn machine() -> Machine {
    Machine::new(spec()).expect("a valid machine")
}

fn read(m: &Machine, path: &str) -> String {
    m.project(path, &ProcessView::default())
        .and_then(|p| p.text().map(str::to_owned))
        .unwrap_or_else(|| panic!("{path} is not a file"))
}

fn link(m: &Machine, path: &str) -> String {
    match m.project(path, &ProcessView::default()) {
        Some(Projection::Link(t)) => t,
        other => panic!("{path} is not a link: {other:?}"),
    }
}

fn entries(m: &Machine, path: &str) -> Vec<String> {
    match m.project(path, &ProcessView::default()) {
        Some(Projection::Dir(e)) => e,
        other => panic!("{path} is not a directory: {other:?}"),
    }
}

#[test]
fn devices_take_the_kernels_numbers() {
    let m = machine();
    let dev = |n: &str| m.blocks().facts(n).expect(n).dev;
    assert_eq!((dev("nvme0n1"), dev("nvme0n1p1"), dev("nvme0n1p2")), ((259, 0), (259, 1), (259, 2)));
    assert_eq!((dev("dm-0"), dev("sda")), ((253, 0), (8, 0)));
    assert_eq!(m.blocks().names().collect::<Vec<_>>(), ["nvme0n1", "nvme0n1p1", "nvme0n1p2", "dm-0", "sda"]);
}

#[test]
fn a_stacked_device_shows_its_leaves_facts() {
    let m = machine();
    let dm = m.blocks().facts("dm-0").expect("dm-0");
    assert_eq!((dm.size, dm.logical_block, dm.physical_block, dm.atomic_write_max, dm.fua), (1 << 30, 512, 4096, 4096, true));
    assert_eq!(read(&m, "/sys/block/dm-0/queue/write_cache"), "write back\n");
    assert_eq!(read(&m, "/sys/block/dm-0/queue/physical_block_size"), "4096\n");
    assert_eq!(read(&m, "/sys/block/sda/queue/write_cache"), "write through\n");
    assert_eq!(read(&m, "/sys/block/sda/queue/fua"), "0\n");
    assert_eq!(read(&m, "/sys/block/sda/queue/atomic_write_max_bytes"), "0\n");
}

#[test]
fn the_stack_reads_both_ways() {
    let m = machine();
    assert_eq!(entries(&m, "/sys/block"), ["dm-0", "nvme0n1", "sda"]);
    assert_eq!(entries(&m, "/sys/block/dm-0/slaves"), ["nvme0n1p1"]);
    assert_eq!(link(&m, "/sys/block/dm-0/slaves/nvme0n1p1"), "../../nvme0n1/nvme0n1p1");
    assert_eq!(entries(&m, "/sys/block/nvme0n1/nvme0n1p1/holders"), ["dm-0"]);
    assert_eq!(link(&m, "/sys/block/nvme0n1/nvme0n1p1/holders/dm-0"), "../../../dm-0");
    assert!(entries(&m, "/sys/block/nvme0n1/holders").is_empty());
    assert_eq!(read(&m, "/sys/block/dm-0/dm/name"), "dm-0\n");
    assert!(read(&m, "/sys/block/dm-0/dm/uuid").starts_with("CRYPT-LUKS2-"));
    // A partition has no queue of its own: its drive's is the one to read.
    assert_eq!(m.project("/sys/block/nvme0n1/nvme0n1p1/queue", &ProcessView::default()), None);
    assert_eq!(read(&m, "/sys/block/nvme0n1/nvme0n1p1/partition"), "1\n");
    assert_eq!(read(&m, "/sys/block/nvme0n1/nvme0n1p2/start"), format!("{}\n", (1u64 << 30) / 512));
    assert_eq!(read(&m, "/sys/block/nvme0n1/size"), format!("{}\n", (4u64 << 30) / 512));
}

#[test]
fn a_device_number_leads_to_its_device() {
    let m = machine();
    assert_eq!(link(&m, "/sys/dev/block/259:1"), "../../block/nvme0n1/nvme0n1p1");
    assert_eq!(link(&m, "/sys/dev/block/253:0"), "../../block/dm-0");
    assert_eq!(read(&m, "/sys/dev/block/253:0/dm/name"), "dm-0\n");
    assert_eq!(link(&m, "/sys/class/block/nvme0n1p2"), "../../block/nvme0n1/nvme0n1p2");
    assert_eq!(read(&m, "/sys/class/block/sda/dev"), "8:0\n");
    assert_eq!(m.project("/sys/dev/block/7:0", &ProcessView::default()), None);
}

#[test]
fn an_nvme_controller_shows_its_drive() {
    let m = machine();
    assert_eq!(entries(&m, "/sys/class/nvme"), ["nvme0"]);
    assert_eq!(read(&m, "/sys/class/nvme/nvme0/model"), format!("{:<40}\n", "Example SSD 2TB"));
    assert_eq!(read(&m, "/sys/class/nvme/nvme0/firmware_rev"), "sim-1   \n");
    assert_eq!(read(&m, "/sys/class/nvme/nvme0/transport"), "pcie\n");
    assert_eq!(read(&m, "/sys/class/nvme/nvme0/queue_count"), "5\n");
    assert_eq!(read(&m, "/sys/class/nvme/nvme0/device/numa_node"), "-1\n");
    assert_eq!(link(&m, "/sys/block/nvme0n1/device"), "../../class/nvme/nvme0");
    assert_eq!(read(&m, "/sys/module/nvme/parameters/poll_queues"), "0\n");
    assert_eq!(m.project("/sys/block/sda/device", &ProcessView::default()), None);
}

#[test]
fn a_machine_without_block_devices_shows_none() {
    let m = Machine::new(MachineSpec::default()).expect("the default machine");
    for path in ["/sys/block", "/sys/dev/block", "/sys/class/nvme", "/sys/module/nvme/parameters/poll_queues", "/sys/class/block"] {
        assert_eq!(m.project(path, &ProcessView::default()), None, "{path}");
    }
    assert_eq!(entries(&m, "/sys"), ["bus", "class", "devices", "fs", "kernel"]);
}

#[test]
fn a_flush_domain_is_the_controller_or_the_drive() {
    let m = machine();
    let b = m.blocks();
    assert_eq!(b.flush_domains("dm-0").into_iter().collect::<Vec<_>>(), ["nvme0"]);
    assert!(b.shares_flush_domain("dm-0", "nvme0n1p2"), "two partitions of one drive share its cache");
    assert!(!b.shares_flush_domain("dm-0", "sda"));
    assert!(b.flush_domains("nowhere").is_empty());
    assert_eq!(b.stack("dm-0").into_iter().collect::<Vec<_>>(), ["dm-0", "nvme0", "nvme0n1", "nvme0n1p1"]);
    assert_eq!(b.stack("sda").into_iter().collect::<Vec<_>>(), ["sda"]);
}

#[test]
fn a_mount_on_a_device_reads_as_its_filesystem() {
    let m = machine();
    let desk = m.mount_of("/var/lib/desk/spx/ticks").expect("under the ext4 mount");
    assert_eq!(
        (desk.kind, desk.f_type, desk.bsize, desk.blocks, desk.dev, desk.dio_align),
        (MountKind::Ext4, EXT4_MAGIC, 4096, (1 << 30) / 4096, (253, 0), 512)
    );
    // btrfs answers an anonymous device, never the block device's number.
    let srv = m.mount_of("/srv").expect("the btrfs mount");
    assert_eq!((srv.f_type, srv.dev.0), (BTRFS_MAGIC, 0));
    let mounts = read(&m, "/proc/self/mounts");
    assert!(mounts.contains("/dev/dm-0 /var/lib/desk ext4 rw,noatime,lazytime 0 0\n"), "{mounts}");
    assert!(mounts.contains("/dev/sda /srv btrfs rw,relatime 0 0\n"), "{mounts}");
    let info = read(&m, "/proc/self/mountinfo");
    assert!(info.contains(&format!("{} 30 253:0 / /var/lib/desk rw,noatime - ext4 /dev/dm-0 rw,lazytime\n", desk.mnt_id)), "{info}");
    assert!(info.contains(&format!("{} 30 0:{} / /srv rw,relatime - btrfs /dev/sda rw\n", srv.mnt_id, srv.dev.1)), "{info}");
    assert_eq!(m.mount_of("/dev/shm/x").expect("tmpfs").dio_align, 0);
}

fn refusal(s: MachineSpec) -> SpecError {
    Machine::new(s).expect_err("refused")
}

#[test]
fn each_block_refusal_names_its_key() {
    let with = |change: fn(&mut MachineSpec)| {
        let mut s = spec();
        change(&mut s);
        refusal(s)
    };
    assert_eq!(with(|s| s.block[0].logical_block = 1000).key(), "block[0].logical_block");
    assert_eq!(with(|s| s.block[0].physical_block = 256).key(), "block[0].physical_block");
    assert_eq!(with(|s| s.block[0].atomic_write_max = 700).key(), "block[0].atomic_write_max");
    assert_eq!(with(|s| s.block[0].partitions[0].size = 8 << 30).key(), "block[0].partitions");
    assert_eq!(with(|s| s.block[1].dm.as_mut().expect("dm").over = vec!["sda".into()]).key(), "block[1].dm.over");
    assert_eq!(with(|s| s.block[2].name = "nvme0n1p2".into()).key(), "block[2].name");
    assert_eq!(with(|s| s.mounts[0].device = None).key(), "mounts[0].device");
    assert_eq!(with(|s| s.mounts[0].device = Some("nvme9n1".into())).key(), "mounts[0].device");
    assert_eq!(with(|s| s.mounts[1].device = Some("dm-0".into())).key(), "mounts[1].device");
    assert_eq!(
        with(|s| s.mounts.push(MountSpec {
            device: Some("sda".into()),
            ..MountSpec::at("/t", MountKind::Tmpfs)
        }))
        .key(),
        "mounts[2].device"
    );
}

#[test]
fn a_torn_write_keeps_the_declared_prefix_or_a_drawn_one() {
    let none = CrashSpec::default();
    assert_eq!(none.torn_len(7, 0, 0, 0, 100, 0), 0, "nothing tears undeclared");
    let fixed = CrashSpec { torn: true, torn_prefix: Some(3) };
    assert_eq!(fixed.torn_len(7, 0, 0, 0, 100, 0), 3);
    assert_eq!(fixed.torn_len(7, 0, 0, 0, 2, 0), 2, "never more than the write");
    let drawn = CrashSpec { torn: true, torn_prefix: None };
    let lens: Vec<u64> = (0..64).map(|n| drawn.torn_len(7, 0, n, 0, 100, 0)).collect();
    assert!(lens.iter().all(|&l| l <= 100));
    assert!(lens.iter().any(|&l| l != lens[0]), "the draw varies with the write: {lens:?}");
    assert_eq!(lens, (0..64).map(|n| drawn.torn_len(7, 0, n, 0, 100, 0)).collect::<Vec<_>>(), "and repeats for one seed");
    assert_ne!(lens, (0..64).map(|n| drawn.torn_len(8, 0, n, 0, 100, 0)).collect::<Vec<_>>(), "another seed draws others");
    // On a device that writes 512 bytes whole, a tear falls on a block boundary of the file.
    let whole = CrashSpec { torn: true, torn_prefix: Some(1300) };
    assert_eq!(whole.torn_len(7, 0, 0, 0, 4096, 512), 1024);
    assert_eq!(whole.torn_len(7, 0, 0, 100, 4096, 512), 924, "the boundary is the file's, not the write's");
    assert_eq!(CrashSpec { torn: true, torn_prefix: Some(3) }.torn_len(7, 0, 0, 0, 4096, 512), 0);
}
