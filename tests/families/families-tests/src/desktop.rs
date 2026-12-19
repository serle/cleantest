//! The Wayland cases' pictures on a real desktop: CUDA draws them and Vulkan's images hold them,
//! in a layout the compositor's GPU reads.

use std::{cell::RefCell, rc::Rc};

use cleantest_conformance::Stop;
use cleantest_sim_wayland::conformance::{Picture, Pictures};
use devlib_wayland::{Compositor, Fourcc, ImageSpec, Modifier, Size};
use wayland_vulkan::{Card, Text, Tone, shown_as};
use worldports::{DmaBuf, FdOf, SyncFile};
use worldports_host::Host;

/// Pictures of the compositor's own GPU.
#[derive(Default)]
pub struct GpuPictures {
    card: RefCell<Option<Rc<Card>>>,
}

impl Pictures<Host> for GpuPictures {
    type Picture = GpuPicture;

    fn make(&self, comp: &Compositor<Host>, size: Size) -> Result<GpuPicture, Stop> {
        let mut card = self.card.borrow_mut();
        if card.is_none() {
            *card = Card::on(&comp.facts().node);
        }
        let card = card.as_ref().ok_or_else(|| Stop::Absent("CUDA and Vulkan on the compositor's GPU".into()))?;
        let offered: Vec<u64> = comp.formats().modifiers(Fourcc::XRGB8888).map(|Modifier(m)| m).collect();
        Ok(GpuPicture(wayland_vulkan::Picture::new(card, size.width, size.height, &offered)))
    }
}

/// One of [`GpuPictures`].
pub struct GpuPicture(wayland_vulkan::Picture);

impl Picture<Host> for GpuPicture {
    fn dma_buf(&self) -> DmaBuf<FdOf<Host>> {
        self.0.dma_buf()
    }

    fn spec(&self) -> ImageSpec {
        shown_as(self.0.image())
    }

    unsafe fn draw(&mut self, turn: u64, size: Size) -> Option<SyncFile<FdOf<Host>>> {
        let mut text = Text::fitted((size.width, size.height), 40, 12);
        text.put(2, 2, "CLEANTEST CONFORMANCE", Tone::Plain, 0);
        text.put(2, 4, "IT NEEDS NOBODY'S HANDS", Tone::Plain, 0);
        text.put(2, 6, &format!("PICTURE {turn}"), Tone::Up, u8::try_from(turn * 4 % 256).unwrap_or(0));
        text.put(2, 8, &format!("{} BY {}", size.width, size.height), Tone::Down, 0);
        // SAFETY: the caller's contract is this call's.
        unsafe { self.0.draw(turn, &text) }
    }
}
