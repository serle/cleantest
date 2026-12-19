//! Tests of the model mounts' facts and ids.

use super::{HUGETLBFS_MAGIC, MNT_UNIQUE_ID_OFFSET, Mounts, TMPFS_MAGIC};
use crate::{
    block::Blocks,
    spec::{MountKind, MountSpec, PageSize},
};

fn hugetlbfs(size: Option<u64>) -> MountSpec {
    MountSpec {
        pagesize: None,
        size,
        ..MountSpec::at("/dev/hugepages/", MountKind::Hugetlbfs)
    }
}

#[test]
fn dev_shm_is_always_a_tmpfs_model_mount() {
    let m = Mounts::new(&[], PageSize::MIB2, &Blocks::default());
    let f = m.mount_of("/dev/shm/board").expect("under /dev/shm");
    assert_eq!((f.f_type, f.bsize, f.blocks, f.bfree), (TMPFS_MAGIC, 4096, 65_536, 65_536));
    assert_eq!(f.dev, (0, 30));
    assert_eq!(f.mnt_id, 36);
    assert!(f.unique_id >= MNT_UNIQUE_ID_OFFSET);
    assert_eq!(m.mount_of("/dev/shmother"), None);
    assert_eq!(m.mount_of("/tmp/x"), None);
}

#[test]
fn hugetlbfs_answers_with_its_page_size() {
    let m = Mounts::new(&[hugetlbfs(None)], PageSize::GIB1, &Blocks::default());
    let f = m.mount_of("/dev/hugepages/a").expect("under the mount");
    assert_eq!((f.f_type, f.bsize, f.blocks), (HUGETLBFS_MAGIC, 1 << 30, 0));
    assert_eq!(f.dev, (0, 31));
    assert_eq!(m.mount_point_of("/dev/hugepages/a"), Some("/dev/hugepages"));
    assert!(m.mounts_lines().contains("hugetlbfs /dev/hugepages hugetlbfs rw,nosuid,nodev,relatime,pagesize=1024M 0 0\n"));
    assert!(m.mountinfo_lines().starts_with("36 30 0:30 / /dev/shm "));
    let sized = Mounts::new(&[hugetlbfs(Some(4 << 30))], PageSize::GIB1, &Blocks::default());
    assert_eq!(sized.mount_of("/dev/hugepages").map(|f| f.blocks), Some(4));
}

#[test]
fn a_remount_gives_new_unique_ids_and_keeps_reusable_ones() {
    let mut m = Mounts::new(&[hugetlbfs(None)], PageSize::MIB2, &Blocks::default());
    let before = m.mount_of("/dev/shm").expect("shm");
    m.remount();
    let after = m.mount_of("/dev/shm").expect("shm");
    assert_eq!(before.mnt_id, after.mnt_id);
    assert!(after.unique_id > before.unique_id, "never reused within a run of boots");
    assert_eq!(before.unique_id, MNT_UNIQUE_ID_OFFSET + 39);
}
