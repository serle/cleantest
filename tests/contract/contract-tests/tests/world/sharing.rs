//! The kernel objects devices share, as a test world models them: a GPU's render node and its
//! syncobjs, `/dev/udmabuf` and its dma-bufs, and the sync files of their fences. Each object is
//! a descriptor of the world's own make that the world's table names, so every look at it
//! (`descriptor_kind`, `dma_buf_info`) and every request on it is answered from the model.

use std::path::{Path, PathBuf};

use cleantest_contract::SimWorld;
use worldports::{DescriptorKind, Fs as _, MemfdFlags, Os as _, Seals, SyncAccess, World as _};

use crate::support::world_from;

/// A world whose machine has one GPU, `renderD128`.
fn with_gpu(name: &str) -> SimWorld {
    world_from("host: { devices: [ { gpu: { model: L4, render_node: renderD128 } } ] }", name).expect("world")
}

/// Doors: `os.descriptor_kind`, `os.udmabuf_create`, `os.dma_buf_export_sync_file`,
/// `os.syncobj_create`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_descriptor_is_told_its_kind() {
    let w = with_gpu("sharing-kinds");
    let os = w.os();
    let page = os.page_size().get();
    let fd = os.memfd_create(c"kinds", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).expect("memfd");
    w.fs().set_len(&fd, 2 * page as u64).expect("its size");
    os.add_seals(&fd, Seals::SHRINK).expect("sealed");
    assert_eq!(os.descriptor_kind(&fd).expect("a memfd's kind"), DescriptorKind::Memfd { seals: Seals::SHRINK });

    let buf = os.udmabuf_create(&fd, 0..2 * page).expect("a udmabuf");
    assert_eq!(os.descriptor_kind(buf.descriptor()).expect("a dma-buf's kind"), DescriptorKind::DmaBuf);
    let info = os.dma_buf_info(&buf).expect("its report");
    assert_eq!((info.exporter.as_str(), info.size), ("udmabuf", 2 * page as u64));

    let file = os.dma_buf_export_sync_file(&buf, SyncAccess::Read).expect("a sync file");
    assert_eq!(os.descriptor_kind(file.descriptor()).expect("a sync file's kind"), DescriptorKind::SyncFile);

    let obj = os.syncobj_create(Path::new("/dev/dri/renderD128"), true).expect("a syncobj");
    match os.descriptor_kind(obj.file()).expect("a render node's kind") {
        DescriptorKind::Device { path, rdev, block } => {
            assert_eq!((path, rdev, block), (PathBuf::from("/dev/dri/renderD128"), (226, 128), false));
        }
        other => panic!("a render node read as {other:?}"),
    }
}

/// The driver's node and parameters are the machine's, and a machine with no GPU has no
/// render node: a syncobj on a node that is not there answers `NotFound`.
///
/// Doors: `os.udmabuf_limits`, `os.syncobj_create`.
#[test]
#[cfg_attr(miri, ignore = "real files")]
fn the_machine_says_which_nodes_there_are() {
    let w = world_from("{}", "sharing-nodes").expect("world");
    let limits = w.os().udmabuf_limits().expect("the module's limits");
    assert_eq!((limits.size_limit, limits.list_limit), (64 << 20, 1024));
    assert_eq!(w.fs().read_to_string("/sys/module/udmabuf/parameters/list_limit").expect("the parameter"), "1024\n");
    assert!(w.fs().read_dir("/dev/dri").is_err(), "no GPU, no /dev/dri");
    let e = w.os().syncobj_create(Path::new("/dev/dri/renderD128"), false).expect_err("no such node");
    assert_eq!(e.kind(), std::io::ErrorKind::NotFound);
}

/// A syncobj exported from one render node's file and imported into another's names the same
/// timeline: a point signalled through either is read through both.
///
/// Doors: `os.syncobj_export`, `os.syncobj_import`, `os.syncobj_signal`, `os.syncobj_query`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn an_exported_syncobj_is_one_timeline() {
    let w = with_gpu("sharing-syncobj");
    let os = w.os();
    let node = Path::new("/dev/dri/renderD128");
    let a = os.syncobj_create(node, false).expect("a syncobj");
    let exported = os.syncobj_export(&a).expect("its descriptor");
    let b = os.syncobj_import(node, exported.descriptor()).expect("imported");
    os.syncobj_signal(&a, 4).expect("point 4");
    assert_eq!(os.syncobj_query(&b).expect("b's last"), 4);
    os.syncobj_signal(&b, 9).expect("point 9");
    assert_eq!(os.syncobj_query(&a).expect("a's last"), 9);
}

/// Through the world a timeline only grows. A second signaller that runs the
/// value backwards (what CUDA does on an imported timeline) is refused before the call
/// (`InvalidInput`), and the timeline keeps its last point; the family engines give the real
/// libraries' acceptance.
///
/// Doors: `os.syncobj_signal`, `os.syncobj_query`.
#[test]
#[cfg_attr(miri, ignore = "real descriptors")]
fn a_timeline_signalled_backwards_through_the_world_is_refused() {
    let w = with_gpu("sharing-backwards");
    let os = w.os();
    let node = Path::new("/dev/dri/renderD128");
    let a = os.syncobj_create(node, false).expect("a syncobj");
    let b = os.syncobj_import(node, os.syncobj_export(&a).expect("its descriptor").descriptor()).expect("imported");
    os.syncobj_signal(&a, 10).expect("point 10");
    let e = os.syncobj_signal(&b, 3).expect_err("point 3 is below 10");
    assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput);
    assert_eq!(os.syncobj_query(&a).expect("a's last"), 10);
}
