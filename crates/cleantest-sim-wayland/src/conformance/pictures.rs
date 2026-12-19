//! Where the cases' pictures come from.

use core::time::Duration;
use std::cell::RefCell;

use cleantest_conformance::Stop;
use cleantest_sim::SimWorld;
use devlib_wayland::{Compositor, Fourcc, ImageSpec, Modifier, Plane, Size};
use worldports::{DmaBuf, EventfdFlags, FdOf, MapFlags, MemfdFlags, Prot, Seals, SyncFile, Timestamp, prelude::*};

use super::failed;

/// A maker of pictures the compositor takes.
pub trait Pictures<W: World> {
    /// One of them.
    type Picture: Picture<W>;

    /// Makes a picture of `size` pixels, for `comp`'s GPU and in a layout it offers.
    ///
    /// # Errors
    ///
    /// Why it cannot be made: `Absent` where this machine has nothing to make it with.
    fn make(&self, comp: &Compositor<W>, size: Size) -> Result<Self::Picture, Stop>;
}

/// Memory with a picture in it.
pub trait Picture<W: World> {
    /// Its memory.
    fn dma_buf(&self) -> DmaBuf<FdOf<W>>;

    /// Where the picture is in it.
    fn spec(&self) -> ImageSpec;

    /// Draws picture number `turn` into the corner of `size` pixels. `None` where it is drawn when
    /// this returns.
    ///
    /// # Safety
    ///
    /// Nobody reads the memory: the compositor has given it back, or never had it.
    unsafe fn draw(&mut self, turn: u64, size: Size) -> Option<SyncFile<FdOf<W>>>;
}

/// Pictures in a simulated world's `/dev/udmabuf`, drawn by the processor, and said to be ready a
/// while later, as a GPU's are.
#[derive(Debug)]
pub struct SimPictures {
    w: SimWorld,
    late: Duration,
}

impl SimPictures {
    /// Pictures that are ready `late` after they are drawn.
    #[must_use]
    pub fn new(w: &SimWorld, late: Duration) -> Self {
        Self { w: w.clone(), late }
    }
}

impl Pictures<SimWorld> for SimPictures {
    type Picture = SimPicture;

    fn make(&self, _: &Compositor<SimWorld>, size: Size) -> Result<SimPicture, Stop> {
        let os = self.w.os();
        let len = (size.width as usize * size.height as usize * 4).next_multiple_of(4096);
        let made = || {
            let file = os.memfd_create(c"picture", MemfdFlags::CLOEXEC | MemfdFlags::ALLOW_SEALING)?;
            self.w.fs().set_len(&file, len as u64)?;
            os.add_seals(&file, Seals::SHRINK)?;
            let buf = os.udmabuf_create(&file, 0..len)?;
            Ok::<_, std::io::Error>((file, buf))
        };
        let (file, buf) = made().map_err(|e| failed(format!("a picture's memory: {e}")))?;
        Ok(SimPicture {
            w: self.w.clone(),
            late: self.late,
            size,
            len,
            file,
            buf,
            lamps: RefCell::default(),
        })
    }
}

type Lamp = <<SimWorld as World>::Threads as Threads>::JoinHandle<()>;

/// One of [`SimPictures`].
#[derive(Debug)]
pub struct SimPicture {
    w: SimWorld,
    late: Duration,
    size: Size,
    len: usize,
    file: FdOf<SimWorld>,
    buf: DmaBuf<FdOf<SimWorld>>,
    /// The threads that raise the fences.
    lamps: RefCell<Vec<Lamp>>,
}

impl SimPicture {
    /// Writes one word into the picture, whoever has it: for a test of what the compositor finds.
    ///
    /// # Panics
    ///
    /// Where the word is not within the picture, or the world has no more memory to map.
    pub fn scribble(&self, at: usize, word: u32) {
        let map = self.w.os().mmap_file(&self.file, 0, self.len, Prot::READ | Prot::WRITE, MapFlags::SHARED).expect("mapped");
        assert!(at * 4 < self.len, "within the picture");
        #[expect(clippy::cast_ptr_alignment, reason = "a mapping starts at a page")]
        let word_at = map.as_ptr().cast::<u32>().wrapping_add(at);
        // SAFETY: the word is within the mapping; another reader's look at it is what is tested.
        unsafe { word_at.write_volatile(word) };
    }
}

impl Picture<SimWorld> for SimPicture {
    fn dma_buf(&self) -> DmaBuf<FdOf<SimWorld>> {
        let copy = self.w.os().dup_cloexec(self.buf.descriptor()).expect("a descriptor");
        DmaBuf::from_exported(copy, self.len)
    }

    fn spec(&self) -> ImageSpec {
        let plane = Plane {
            offset: 0,
            pitch: self.size.width * 4,
        };
        ImageSpec {
            size: self.size,
            format: Fourcc::XRGB8888,
            modifier: Modifier::LINEAR,
            planes: [Some(plane), None, None, None],
        }
    }

    unsafe fn draw(&mut self, turn: u64, _: Size) -> Option<SyncFile<FdOf<SimWorld>>> {
        // A word the last picture did not have there is enough for a reader to tell them apart.
        self.scribble(0, u32::try_from(turn & 0xffff_ffff).unwrap_or(0));
        if self.late.is_zero() {
            return None;
        }
        let (fence, file) = self.w.memories().new_sync_file("drawn").expect("a fence");
        let file = self.w.os().adopt_fd(file).expect("a descriptor of this world");
        let (w, at) = (self.w.clone(), self.w.clock().now() + self.late);
        let lamp = self.w.threads().spawn("drawing", move || {
            w.clock().sleep_by(at);
            fence.signal();
            // The fence is a card's, and a sleeper of a scheduled run looks again only once a part
            // of the world changed: here, its descriptors.
            drop(w.os().eventfd(0, EventfdFlags::empty()));
        });
        self.lamps.borrow_mut().push(lamp.expect("a thread"));
        // SAFETY: the descriptor is a sync file, made above.
        Some(unsafe { SyncFile::from_exported(file) })
    }
}

impl Drop for SimPicture {
    fn drop(&mut self) {
        for lamp in self.lamps.get_mut() {
            let _ = self.w.threads().join_by(lamp, Timestamp::MAX);
        }
    }
}
