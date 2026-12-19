//! What the compositor does with descriptors, by the world's calls: the files it sends, the
//! timelines it is sent, and the pictures it reads.

use core::{ffi::CStr, hash::Hasher as _};
use std::{
    hash::DefaultHasher,
    os::fd::BorrowedFd,
    path::{Path, PathBuf},
};

use cleantest_sim::SimWorld;
use devlib_wayland::{Fourcc, Modifier};
use worldports::{DescriptorKind, DmaBuf, FdOf, LendFd as _, MapFlags, MemfdFlags, Prot, ReceivedFdOf, Seals, Syncobj, prelude::*};

/// A descriptor the program sent.
pub(crate) type Came = ReceivedFdOf<SimWorld>;
/// One the compositor sends.
pub(crate) type Goes = FdOf<SimWorld>;

/// The modifiers the compositor's GPU takes, best first: one of NVIDIA's tiled layouts, and rows.
pub(crate) const MODIFIERS: [Modifier; 2] = [Modifier(0x300_0000_0060_6014), Modifier::LINEAR];
/// What a dma-buf is made of.
const PAGE: usize = 4096;
/// A layout only the monitor reads.
const SCANOUT_ONLY: Modifier = Modifier(0x300_0000_00e0_8014);
/// The formats, each with every modifier.
pub(crate) const FORMATS: [Fourcc; 4] = [Fourcc::XRGB8888, Fourcc::ARGB8888, Fourcc::XBGR8888, Fourcc::ABGR8888];

/// The format table, 16 bytes a row: the GPU's pairs first, then the monitor's own.
pub(crate) fn table() -> Vec<u8> {
    let pairs = FORMATS.iter().flat_map(|f| MODIFIERS.iter().map(move |m| (*f, *m)));
    pairs
        .chain([(Fourcc::XRGB8888, SCANOUT_ONLY)])
        .flat_map(|(format, modifier)| {
            let mut row = [0; 16];
            row[..4].copy_from_slice(&format.0.to_ne_bytes());
            row[8..].copy_from_slice(&modifier.0.to_ne_bytes());
            row
        })
        .collect()
}

/// One plane of an image.
#[derive(Debug)]
pub(crate) struct PlaneSent {
    pub(crate) buf: DmaBuf<Goes>,
    pub(crate) offset: u32,
    pub(crate) stride: u32,
    pub(crate) modifier: Modifier,
}

/// An image the compositor took.
#[derive(Debug)]
pub(crate) struct Picture {
    pub(crate) number: u32,
    pub(crate) size: [i32; 2],
    plane: PlaneSent,
}

/// What an import was answered.
pub(crate) enum Import {
    Taken(Picture),
    Failed,
    /// A plane reaches past its memory.
    OutOfBounds,
}

/// The world, and the GPU the compositor draws with.
#[derive(Clone, Debug)]
pub(crate) struct Kit {
    pub(crate) w: SimWorld,
    pub(crate) node: PathBuf,
    /// The device number of the node.
    pub(crate) device: u64,
}

impl Kit {
    /// The kit on the first render node the machine declares.
    ///
    /// # Panics
    ///
    /// On a machine with none.
    pub(crate) fn new(w: &SimWorld) -> Self {
        let nodes = w.fs().read_dir("/dev/dri").unwrap_or_default();
        let first = nodes.iter().filter_map(|n| n.name.to_str()).find(|n| n.starts_with("renderD"));
        let name = first.expect("a compositor draws with a GPU: declare one with a `render_node: renderD128`");
        let minor: u64 = name["renderD".len()..].parse().expect("a render node's number");
        Self {
            w: w.clone(),
            node: Path::new("/dev/dri").join(name),
            device: 226 << 8 | minor & 0xff | (minor & !0xff) << 12,
        }
    }

    /// A sealed file of `bytes`, to send.
    pub(crate) fn file(&self, name: &CStr, bytes: &[u8]) -> Goes {
        let os = self.w.os();
        let file = os.memfd_create(name, MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING).expect("a memfd");
        self.w.fs().set_len(&file, bytes.len() as u64).expect("its size");
        let map = os.mmap_file(&file, 0, bytes.len(), Prot::READ | Prot::WRITE, MapFlags::SHARED).expect("mapped");
        // SAFETY: the mapping holds `bytes.len()` bytes, writable, of a file nobody else has yet.
        unsafe { map.as_ptr().copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) };
        drop(map);
        os.add_seals(&file, Seals::SHRINK | Seals::GROW | Seals::WRITE).expect("sealed");
        file
    }

    /// The timeline a descriptor is; `None` for any other.
    pub(crate) fn timeline(&self, fd: &Came) -> Option<Syncobj<Goes>> {
        self.w.os().syncobj_import(&self.node, fd).ok()
    }

    /// The memory a plane's descriptor names, whatever it is.
    pub(crate) fn memory(&self, fd: &Came) -> DmaBuf<Goes> {
        DmaBuf::from_exported(self.w.os().dup_cloexec(fd).expect("a descriptor to spare"), 0)
    }

    /// Whether `point` is raised.
    pub(crate) fn is_raised(&self, point: &Point) -> bool {
        self.w.os().syncobj_query(&point.on).is_ok_and(|last| last >= point.at)
    }

    /// Raises `point`.
    pub(crate) fn raise(&self, point: &Point) {
        self.w.os().syncobj_signal(&point.on, point.at).expect("a timeline that was imported");
    }

    /// Takes an image, where its first plane is in a dma-buf that holds it.
    pub(crate) fn import(&self, number: u32, size: [i32; 2], plane: PlaneSent) -> Import {
        if !matches!(self.w.os().descriptor_kind(plane.buf.descriptor()), Ok(DescriptorKind::DmaBuf)) {
            return Import::Failed;
        }
        let rows = if plane.modifier == Modifier::LINEAR { i64::from(size[1]) } else { 1 };
        let needs = i64::from(plane.offset) + i64::from(plane.stride) * rows;
        let picture = Picture { number, size, plane };
        if needs > i64::try_from(self.held_by(&picture)).unwrap_or(i64::MAX) {
            return Import::OutOfBounds;
        }
        if picture.plane.modifier == Modifier::LINEAR && i64::from(picture.plane.stride) < i64::from(size[0]) * 4 {
            return Import::Failed;
        }
        Import::Taken(picture)
    }

    /// The bytes of the dma-buf a picture is in.
    fn held_by(&self, picture: &Picture) -> usize {
        self.with_fd(picture, |fd| self.w.memories().dma_buf(fd).map(|e| e.memory().len()))
            .flatten()
            .or_else(|| self.w.os().dma_buf_info(&picture.plane.buf).ok().and_then(|i| usize::try_from(i.size).ok()))
            .unwrap_or(0)
    }

    fn with_fd<R>(&self, picture: &Picture, f: impl FnOnce(BorrowedFd<'_>) -> R) -> Option<R> {
        picture.plane.buf.descriptor().lend_fd().ok().map(f)
    }

    /// A mark of what a picture holds now: two looks that differ are a write between them.
    pub(crate) fn mark(&self, picture: &Picture) -> Option<u64> {
        let mut mark = DefaultHasher::new();
        let device = self.with_fd(picture, |fd| self.w.memories().dma_buf(fd)).flatten();
        if let Some(exported) = device {
            let memory = exported.memory();
            let mut bytes = vec![0; memory.len()];
            memory.read_bytes(0, &mut bytes);
            mark.write(&bytes);
            return Some(mark.finish());
        }
        let len = self.held_by(picture);
        let map = self.w.os().mmap_file(picture.plane.buf.descriptor(), 0, len, Prot::READ, MapFlags::SHARED).ok()?;
        for at in (0..len).step_by(PAGE) {
            // SAFETY: the mapping is `len` bytes, whole pages, and readable. The program may be
            // writing: that is what is looked for, so each page is read once and as it stands.
            let page = unsafe { map.as_ptr().wrapping_add(at).cast::<[u8; PAGE]>().read_volatile() };
            mark.write(&page);
        }
        Some(mark.finish())
    }
}

/// A place on a timeline.
#[derive(Clone, Debug)]
pub(crate) struct Point {
    pub(crate) on: std::sync::Arc<Syncobj<Goes>>,
    pub(crate) at: u64,
}
