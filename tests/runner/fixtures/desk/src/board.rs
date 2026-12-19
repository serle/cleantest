//! One SPX quote in shared memory: the feed's process writes it, every other process reads it.

use std::{
    io,
    sync::atomic::{AtomicU32, Ordering},
};

use worldports::{PageSize, RegionOf, World, WorldExt, prelude::*};
use worldports_host::Host;

use crate::points;

const NAME: &str = "/spx-board";
const PAGE: usize = 4096;
/// The words of the page: a version, which is odd while a quote is being written, and the quote.
const VERSION: usize = 0;
const BID: usize = 1;
const ASK: usize = 2;

/// The board, as one process has it mapped.
#[derive(Debug)]
pub struct Board<W: World = Host> {
    world: W,
    page: RegionOf<W>,
}

impl<W: World> Board<W> {
    /// Makes the board, with a quote of 0 at 0.
    ///
    /// # Errors
    ///
    /// Returns the kernel's refusal.
    pub fn create(world: &W) -> io::Result<Self> {
        let page = world.shm().create(NAME, PAGE, PageSize::Base)?;
        Ok(Self { world: world.clone(), page })
    }
    /// Opens the board that another process made.
    ///
    /// # Errors
    ///
    /// Returns the kernel's refusal, `NotFound` before the board is made.
    pub fn open(world: &W) -> io::Result<Self> {
        let page = world.shm().open(NAME)?;
        Ok(Self { world: world.clone(), page })
    }
    /// Writes a quote, in cents.
    pub fn publish(&self, bid: u32, ask: u32) {
        let version = self.word(VERSION).load(Ordering::Relaxed);
        self.word(VERSION).store(version + 1, Ordering::Release);
        self.word(BID).store(bid, Ordering::Release);
        self.world.at(points::HALF).reach();
        self.word(ASK).store(ask, Ordering::Release);
        self.word(VERSION).store(version + 2, Ordering::Release);
    }
    /// Returns the quote; `None` while one is half written.
    pub fn read(&self) -> Option<(u32, u32)> {
        let version = self.word(VERSION).load(Ordering::Acquire);
        let quote = (self.word(BID).load(Ordering::Acquire), self.word(ASK).load(Ordering::Acquire));
        let is_whole = version.is_multiple_of(2) && self.word(VERSION).load(Ordering::Acquire) == version;
        is_whole.then_some(quote)
    }
    fn word(&self, n: usize) -> &AtomicU32 {
        assert!(n <= ASK, "word {n} of the board");
        #[expect(clippy::cast_ptr_alignment, reason = "a region starts at a page, and 4 * n is a multiple of 4")]
        let at = self.page.as_ptr().wrapping_add(4 * n).cast::<u32>();
        // SAFETY: four bytes of the page, aligned, which every process touches as atomics alone.
        unsafe { AtomicU32::from_ptr(at) }
    }
}
