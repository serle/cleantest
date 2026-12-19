//! Where the bytes of an image lie in its memory.
//!
//! A linear image is its rows, one after the other. A tiled one is made of GOBs of 64 bytes by 8
//! rows, stacked into blocks, as NVIDIA's modifiers say (`DRM_FORMAT_MOD_NVIDIA_BLOCK_LINEAR_2D`):
//!
//! ```text
//!  one block, `1 << height` GOBs high       one GOB, 512 bytes, in runs of 16
//!  ┌──────┐┌──────┐                         bytes 0..16   16..32  32..48  48..64
//!  │ GOB 0││ GOB n│   the next block is     row 0:  0       4      16      20
//!  │ GOB 1││  ..  │   to the right          row 1:  1       5      17      21
//!  └──────┘└──────┘                         row 4:  8      12      24      28
//! ```

use devlib_vulkan::abi::VkFormat;

/// The modifier of a linear image.
pub(crate) const LINEAR: u64 = 0;
/// The modifier of a tiled image whose blocks are one GOB high: the height is its low four bits.
pub(crate) const TILED: u64 = 0x300_0000_0060_6010;
/// The highest block, `1 << 5` GOBs.
pub(crate) const HIGHEST: u32 = 5;

const GOB_WIDTH: u64 = 64;
const GOB_ROWS: u64 = 8;
const GOB: u64 = GOB_WIDTH * GOB_ROWS;
/// The bytes of one row that lie together in a tiled image.
const RUN: u64 = 16;

/// The layout of one image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Layout {
    pub(crate) modifier: u64,
    /// The bytes of a texel.
    pub(crate) texel: u64,
    /// The bytes from one row to the next.
    pub(crate) pitch: u64,
    /// The bytes of the image.
    pub(crate) size: u64,
    /// How many GOBs high a block is, as a power of two: `None` of a linear image.
    block: Option<u32>,
}

/// The bytes of a texel of `format`, for the formats the simulated card has.
pub(crate) const fn texel(format: VkFormat) -> Option<u64> {
    match format.0 {
        // `R8_UNORM`.
        9 => Some(1),
        // `R5G6B5_UNORM`, `R8G8_UNORM`.
        4 | 16 => Some(2),
        // The 8-bit four-channel formats and the two 2:10:10:10 ones.
        37 | 44 | 50 | 58 | 64 => Some(4),
        // `R16G16B16A16_SFLOAT`.
        97 => Some(8),
        _ => None,
    }
}

impl Layout {
    /// The layout of an image of `width` by `height` texels.
    pub(crate) const fn new(modifier: u64, texel: u64, width: u32, height: u32) -> Self {
        let (row, height) = (width as u64 * texel, height as u64);
        if modifier == LINEAR {
            let pitch = row.next_multiple_of(32);
            return Self {
                modifier,
                texel,
                pitch,
                size: pitch * height,
                block: None,
            };
        }
        let block = (modifier & 0xf) as u32;
        let pitch = row.next_multiple_of(GOB_WIDTH);
        Self {
            modifier,
            texel,
            pitch,
            size: pitch * height.next_multiple_of(GOB_ROWS << block),
            block: Some(block),
        }
    }

    /// The alignment its memory needs.
    pub(crate) const fn alignment(&self) -> u64 {
        if self.block.is_some() { 0x400 } else { 0x20 }
    }

    /// Where byte `x` of row `y` lies, and how many bytes of the row follow it there.
    pub(crate) const fn place(&self, x: u64, y: u64) -> (u64, u64) {
        let Some(block) = self.block else { return (y * self.pitch + x, self.pitch - x) };
        let (across, down) = (x / GOB_WIDTH, y / GOB_ROWS);
        let blocks = (down >> block) * (self.pitch / GOB_WIDTH) + across;
        let gob = (blocks << block) + (down & ((1 << block) - 1));
        let run = (x % 64 / 32) << 4 | (y % 8 / 4) << 3 | (x % 32 / 16) << 2 | (y % 4);
        (gob * GOB + run * RUN + x % RUN, RUN - x % RUN)
    }
}

/// The modifier the driver picks among `offered` for an image `height` rows high: the lowest block
/// that holds the image's rows, and no higher than 16 GOBs while there is a choice.
pub(crate) fn pick(offered: &[u64], height: u32) -> Option<u64> {
    const USUAL: u32 = 4;
    let wanted = (0..USUAL).find(|h| 8 << h >= height).unwrap_or(USUAL);
    let tiled = |h: &u32| offered.contains(&(TILED + u64::from(*h)));
    let block = (wanted..=USUAL).find(tiled).or_else(|| (0..wanted).rev().find(tiled)).or_else(|| Some(HIGHEST).filter(tiled));
    block.map(|h| TILED + u64::from(h)).or_else(|| offered.contains(&LINEAR).then_some(LINEAR))
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::{LINEAR, Layout, TILED, pick};

    #[test]
    fn every_byte_of_an_image_has_a_place_of_its_own() {
        for modifier in [LINEAR, TILED, TILED + 1, TILED + 4] {
            let layout = Layout::new(modifier, 4, 70, 50);
            let places: BTreeSet<u64> = (0..50).flat_map(|y| (0..280).map(move |x| layout.place(x, y).0)).collect();
            assert_eq!(places.len(), 50 * 280, "{modifier:#x}");
            assert!(places.last().is_some_and(|last| *last < layout.size), "{modifier:#x}");
        }
    }

    #[test]
    fn a_run_lies_together() {
        let layout = Layout::new(TILED + 3, 4, 70, 70);
        for (x, y) in [(0, 0), (20, 3), (100, 69), (271, 8)] {
            let (at, len) = layout.place(x, y);
            assert!((0..len).all(|i| layout.place(x + i, y).0 == at + i), "{x} {y}");
        }
    }

    /// Where the card was seen to put some bytes of an image 250 texels wide, in blocks of two GOBs.
    #[test]
    fn the_places_are_the_cards() {
        let layout = Layout::new(TILED + 1, 4, 250, 130);
        let seen = [
            (0, 1, 16),
            (16, 0, 64),
            (0, 4, 128),
            (32, 0, 256),
            (0, 8, 512),
            (64, 0, 1024),
            (0, 16, 16_384),
            (117, 13, 1024 + 512 + 256 + 128 + 64 + 16 + 5),
        ];
        for (x, y, at) in seen {
            assert_eq!(layout.place(x, y).0, at, "byte {x} of row {y}");
        }
    }

    /// The card's picks, as they were read from it.
    #[test]
    fn the_pick_is_the_cards() {
        let all: Vec<u64> = (0..6).rev().map(|h| TILED + h).chain([LINEAR]).collect();
        for (height, block) in [(1, 0), (16, 1), (50, 3), (64, 3), (256, 4), (480, 4), (1350, 4)] {
            assert_eq!(pick(&all, height), Some(TILED + block), "{height}");
        }
        assert_eq!(pick(&[TILED + 5], 64), Some(TILED + 5));
        assert_eq!(pick(&[LINEAR], 64), Some(LINEAR));
        assert_eq!(pick(&[], 64), None);
    }
}
