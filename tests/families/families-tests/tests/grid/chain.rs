//! A grid of option prices on its way to the screen, with no copy through the host once it is on
//! the GPU:
//!
//! ```text
//!  CUDA writes the texels ──(timeline: turn n)──▶ Vulkan copies them into an image
//!       into a buffer of Vulkan's                    of the compositor's own layout
//!                                                            │
//!  the compositor shows it ◀──(sync file: the acquire point)─┘ dma-buf
//!       and gives the image back (release point) ──▶ the next turn is drawn in it
//! ```

use core::time::Duration;

use devlib_cuda::MappedBuffer;
use devlib_vulkan::{
    Binary, BinaryHandle, BinarySpec, Exports, Image, ImageSpec, Properties, Semaphore,
    abi::{VkFormat, VkImageUsageFlags},
};
use devlib_wayland::{self as wayland, Compositor, CompositorSpec, Event, Fourcc, Frame, FrameId, Modifier, Plane, Seat, Size, Window, WindowSpec};
use worldports::{ShareFds, Timestamp, prelude::*};

use super::bench::{Area, Both, Program, cuda};

/// The strikes down the side and the columns: bid, ask, the greeks.
const ROWS: u32 = 6;
const COLUMNS: u32 = 8;
/// The images shown in turn.
const PANES: usize = 3;
/// More than any step takes.
const SOON: Duration = Duration::from_secs(5);

/// What the compositor is told of a picture's readiness.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Acquire {
    /// The sync file of the copy into the image.
    Given,
    /// The fault: that it is ready, while the GPU has still to draw it.
    LeftOut,
}

/// One picture: where CUDA writes it, and what the compositor reads.
struct Pane<W: World> {
    texels: Vec<u8>,
    buffer: MappedBuffer<W>,
    area: Area<W>,
    ready: Semaphore<W, Binary>,
    image: Image<W>,
    shown: wayland::Image<W>,
}

/// The grid's texels at `turn`: a cell for each price, whose colour goes with the price.
fn prices(size: Size, turn: u32) -> Vec<u8> {
    let cell = |x: u32, y: u32| (y * ROWS / size.height, x * COLUMNS / size.width);
    let texel = |x, y| {
        let (row, column) = cell(x, y);
        // An SPX chain, five points from strike to strike, which moves a little each turn.
        let price = (5900 + 5 * row) ^ (turn * 37 + 11 * column);
        price.wrapping_mul(0x0001_0307) & 0x00ff_ffff
    };
    (0..size.height).flat_map(|y| (0..size.width).flat_map(move |x| texel(x, y).to_ne_bytes())).collect()
}

fn soon(w: &impl World) -> Timestamp {
    w.clock().now() + SOON
}

impl<W: ShareFds> Pane<W> {
    fn new(w: &W, comp: &Compositor<W>, both: &Both<W>, vk: &Program<W>, size: Size) -> Self {
        let modifiers: Vec<u64> = comp.formats().modifiers(Fourcc::XRGB8888).map(|Modifier(m)| m).collect();
        let spec = ImageSpec {
            format: VkFormat::B8G8R8A8_UNORM,
            width: size.width,
            height: size.height,
            usage: VkImageUsageFlags::TRANSFER_DST_BIT | VkImageUsageFlags::TRANSFER_SRC_BIT,
            modifiers: &modifiers,
            exports: Exports::DMA_BUF,
            wanted: Properties::DEVICE_LOCAL,
        };
        let image = Image::new(&vk.device, spec).expect("an image the compositor reads");
        let area = vk.area(u64::from(size.width) * u64::from(size.height) * 4, Properties::DEVICE_LOCAL);
        let spec = BinarySpec {
            exportable: true,
            only: Some(BinaryHandle::SyncFile),
        };
        let small = |n: u64| u32::try_from(n).expect("a picture's");
        let mut planes = [None; 4];
        for (at, plane) in planes.iter_mut().zip(image.planes()) {
            *at = Some(Plane {
                offset: small(plane.offset),
                pitch: small(plane.pitch),
            });
        }
        let seen_as = wayland::ImageSpec {
            size,
            format: Fourcc::XRGB8888,
            modifier: Modifier(image.modifier()),
            planes,
        };
        let buf = image.memory().export_dma_buf().expect("a dma-buf");
        // SAFETY: the dma-buf holds an image of that spec, and it is drawn only while it is free.
        let shown = unsafe { comp.import_by(&buf, seen_as, soon(w)) };
        Self {
            texels: Vec::new(),
            buffer: both.mapped(&area.memory),
            area,
            ready: Semaphore::new(&vk.device, spec).expect("a binary semaphore"),
            image,
            shown: shown.expect("the compositor takes the image").expect("in time"),
        }
    }
}

/// Shows `turns` pictures of the grid in a window, each in an image the compositor has given back,
/// and waits for the last to be on the screen. Each image then holds the prices it was last drawn
/// with.
///
/// # Panics
///
/// Where a step fails, or a picture is not the one that was drawn.
pub fn runs<W: ShareFds>(w: &W, size: Size, turns: u32, acquire: Acquire) {
    let spec = CompositorSpec {
        seat: Seat::KeyboardAndPointer,
        node: None,
    };
    let comp = Compositor::connect_by(w, spec, soon(w)).expect("a compositor").expect("in time");
    let window = Window::open_by(&comp, WindowSpec::new("options", "SPX options", size), soon(w));
    let window = window.expect("a window").expect("in time");
    let both = Both::open(w);
    let _current = both.context.current().expect("current");
    let vk = Program::new(&both.card);
    let drawn = vk.timeline();
    let (signals, stream) = (both.semaphore(&drawn), both.stream());
    let mut panes: Vec<_> = (0..PANES).map(|_| Pane::new(w, &comp, &both, &vk, size)).collect();

    let mut last = None;
    for turn in 1..=turns {
        let by = soon(w);
        let at = loop {
            if let Some(at) = panes.iter().position(|p| p.shown.is_free()) {
                break at;
            }
            comp.poll_by(by).expect("a connection").expect("an image comes back in time");
        };
        let pane = &mut panes[at];
        pane.texels = prices(size, turn);
        cuda!(both.gpu; cuMemcpyHtoDAsync_v2(pane.buffer.ptr(), pane.texels.as_ptr().cast(), pane.texels.len(), stream.stream););
        stream.signal(&signals, turn.into());
        let copy = vk.handing(&pane.area, &pane.image);
        vk.submit(copy, &[(drawn.as_ptr(), turn.into())], &[(pane.ready.as_ptr(), 0)]);
        // SAFETY: its signal was submitted just now, and all that it waits for before it.
        let ready = unsafe { pane.ready.export_sync_file() }.expect("a sync file");
        let frame = match (acquire, &ready) {
            (Acquire::Given, Some(ready)) => Frame::ready_at(ready),
            // With no file, the copy has ended already.
            (Acquire::Given, None) | (Acquire::LeftOut, _) => Frame::ready(),
        };
        last = Some(window.show(&pane.shown, frame).expect("a frame"));
    }
    is_shown(w, &comp, last.expect("a turn"));

    stream.ended();
    vk.idle();
    for (number, pane) in panes.iter().enumerate().filter(|(_, p)| !p.texels.is_empty()) {
        assert!(vk.texels(&pane.image) == pane.texels, "image {number} holds another picture than CUDA wrote");
    }
}

/// Waits until `last` is on the screen.
fn is_shown<W: World>(w: &W, comp: &Compositor<W>, last: FrameId) {
    let by = soon(w);
    loop {
        match comp.poll_by(by).expect("a connection").expect("the last picture is shown in time") {
            Event::Presented { frame, .. } if frame == last => return,
            Event::Skipped { frame, .. } if frame == last => panic!("the last picture was never shown"),
            _ => {}
        }
    }
}
