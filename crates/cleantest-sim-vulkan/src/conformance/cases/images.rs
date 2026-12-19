//! Images with format modifiers: texels in and out, and where they lie in between.

use core::sync::atomic::Ordering;

use cleantest_conformance::{Armed, Stop};
use devlib_vulkan::{
    DmaBufImport, Exports, Image, ImageSpec, Memory, Properties,
    abi::{VkExternalMemoryHandleTypeFlags as Handles, VkFormat, VkImageLayout, VkImageUsageFlags},
};
use worldports::{DmaBuf, ShareFds, World};

use super::memory::contents;
use crate::{
    conformance::bench::{Area, Bench, Program, made, require},
    layout::{Layout, TILED, pick, texel},
    model,
};

const BGRA: VkFormat = VkFormat::B8G8R8A8_UNORM;
/// Neither a whole number of GOBs wide nor of blocks high.
const WIDTH: u32 = 250;
const HEIGHT: u32 = 130;

const fn spec(modifiers: &[u64], (format, width, height): (VkFormat, u32, u32)) -> ImageSpec<'_> {
    ImageSpec {
        format,
        width,
        height,
        usage: VkImageUsageFlags(VkImageUsageFlags::TRANSFER_DST_BIT.0 | VkImageUsageFlags::TRANSFER_SRC_BIT.0),
        modifiers,
        exports: Exports::DMA_BUF,
        wanted: Properties::DEVICE_LOCAL,
    }
}

/// An area with a picture's texels packed in it, each word its own.
fn picture<W: World>(program: &Program<W>, bytes: u64) -> Result<Area<W>, Stop> {
    let area = program.host(bytes.next_multiple_of(4))?;
    area.write(|i| i.wrapping_mul(0x9e37_79b9));
    Ok(area)
}

/// A picture copied into an image comes back the same, whatever the image's modifier.
pub(super) fn there_and_back<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let bytes = u64::from(WIDTH) * u64::from(HEIGHT) * 4;
    let (sent, back) = (picture(&program, bytes)?, program.host(bytes)?);
    for modifier in model::modifiers() {
        let image = made("an image", Image::new(&program.device, spec(&[modifier], (BGRA, WIDTH, HEIGHT))))?;
        back.write(|_| 0);
        let command = program.begin()?;
        program.lay_out(command, &image, VkImageLayout::UNDEFINED, VkImageLayout::TRANSFER_DST_OPTIMAL);
        program.copy_image(command, &sent, &image, true);
        program.lay_out(command, &image, VkImageLayout::TRANSFER_DST_OPTIMAL, VkImageLayout::TRANSFER_SRC_OPTIMAL);
        program.copy_image(command, &back, &image, false);
        program.to_host(command, &back);
        program.run(command)?;
        require(sent.read() == back.read(), || format!("{modifier:#x}: the picture that came back is another"))?;
    }
    Ok(())
}

/// Each texel lies in the image's memory where its modifier says.
pub(super) fn places<A: Armed<World: ShareFds>>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    for format in [BGRA, VkFormat(9), VkFormat(16), VkFormat(97)] {
        let texel = texel(format).ok_or_else(|| Stop::Failed(format!("no texel of format {}", format.0)))?;
        for modifier in [model::modifiers().next(), Some(TILED + 1), Some(0)].into_iter().flatten() {
            let sent = picture(&program, u64::from(WIDTH) * u64::from(HEIGHT) * texel)?;
            let image = made("an image", Image::new(&program.device, spec(&[modifier], (format, WIDTH, HEIGHT))))?;
            let layout = Layout::new(modifier, texel, WIDTH, HEIGHT);
            let plane = (image.planes()[0].offset, image.planes()[0].pitch);
            require(plane == (0, layout.pitch), || format!("{modifier:#x}: the plane is {plane:?}, not at 0 by {}", layout.pitch))?;

            let buf = made("the image's dma-buf", image.memory().export_dma_buf())?;
            // The driver rounds the memory up to whole pages of the card's, and so is the dma-buf.
            let whole = usize::try_from(image.memory().len()).map_err(|e| Stop::Failed(e.to_string()))?.next_multiple_of(1 << 16);
            let import = DmaBufImport {
                buf: DmaBuf::from_exported(buf.into_descriptor(), whole),
                wanted: Properties::DEVICE_LOCAL,
            };
            // SAFETY: the image's memory lives while the image does, and the copies are in order.
            let memory = made("its import", unsafe { Memory::import_dma_buf(&program.device, import) })?;
            let bytes = memory.len();
            let raw = program.over(memory, bytes, Handles::DMA_BUF_BIT_EXT)?;

            let command = program.begin()?;
            program.lay_out(command, &image, VkImageLayout::UNDEFINED, VkImageLayout::TRANSFER_DST_OPTIMAL);
            program.copy_image(command, &sent, &image, true);
            program.run(command)?;
            let lies = contents(&program, &raw)?;
            let lies: Vec<u8> = lies.iter().flat_map(|w| w.to_ne_bytes()).collect();
            let sent: Vec<u8> = sent.words().iter().flat_map(|w| w.load(Ordering::Relaxed).to_ne_bytes()).collect();
            let row = u64::from(WIDTH) * texel;
            let wrong = (0..u64::from(HEIGHT)).flat_map(|y| (0..row).map(move |x| (x, y))).find(|&(x, y)| {
                let at = |n: u64| usize::try_from(n).unwrap_or(usize::MAX);
                lies.get(at(layout.place(x, y).0)) != sent.get(at(y * row + x))
            });
            require(wrong.is_none(), || format!("format {} as {modifier:#x}: byte {wrong:?} lies elsewhere", format.0))?;
        }
    }
    Ok(())
}

/// Which of several modifiers the driver takes for an image of each height.
pub(super) fn picked<A: Armed>(bench: &Bench<'_, A>) -> Result<(), Stop> {
    let program = bench.program()?;
    let all: Vec<u64> = model::modifiers().collect();
    for height in [1, 16, 50, 64, 256, 480] {
        let image = made("an image", Image::new(&program.device, spec(&all, (BGRA, 64, height))))?;
        let known = pick(&all, height);
        require(Some(image.modifier()) == known, || format!("{height} rows got {:#x}, not {known:x?}", image.modifier()))?;
    }
    Ok(())
}
