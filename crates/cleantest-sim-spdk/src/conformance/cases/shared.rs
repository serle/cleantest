//! One IOMMU map for two libraries: each adds to it and takes from it without asking the other, so
//! one's unmap takes a range from both. A drive's write into it is then dropped, and the read that
//! asked for it ends well all the same.

use core::cell::{Cell, RefCell};

use cleantest_conformance::{Armed, Stop};

use crate::conformance::{
    attached::{Attached, Io},
    bench::{Bench, Pages, require, same},
    rig::Controller,
    sharing::Sharing,
};

const HALF: usize = Pages::WHOLE;
/// What a range is filled with before a read, unlike what is on the drive.
const MARK: u8 = 0xa5;

/// Memory that both libraries are told of, in ranges of [`HALF`]. What a case that fails leaves
/// registered or mapped is taken back when this goes, so that the next case begins with nothing.
struct Both<'c, 'r, A: Armed> {
    bench: &'c Bench<'r, A>,
    dpdk: &'c Sharing<'c, A::World>,
    pages: Pages,
    /// Where each range starts that SPDK has, and that DPDK has.
    spdk_has: RefCell<Vec<usize>>,
    dpdk_has: RefCell<Vec<usize>>,
    known: Cell<bool>,
}

/// Notes what a call answered, where it did what it was asked.
fn noted(code: i32, note: impl FnOnce()) -> i32 {
    if code == 0 {
        note();
    }
    code
}

fn strike(from: &RefCell<Vec<usize>>, offset: usize) {
    let mut all = from.borrow_mut();
    if let Some(at) = all.iter().position(|o| *o == offset) {
        all.remove(at);
    }
}

impl<'c, 'r, A: Armed> Both<'c, 'r, A> {
    fn new(bench: &'c Bench<'r, A>, dpdk: &'c Sharing<'c, A::World>, ranges: usize) -> Result<Self, Stop> {
        let pages = Pages::new(ranges * HALF);
        dpdk.register(&pages)?;
        Ok(Self {
            bench,
            dpdk,
            pages,
            spdk_has: RefCell::default(),
            dpdk_has: RefCell::default(),
            known: Cell::new(true),
        })
    }
    fn register(&self, offset: usize) -> i32 {
        // SAFETY: whole pages, which stay until they are unregistered, at the latest by the drop.
        let code = unsafe { self.bench.spdk.spdk_mem_register(self.pages.at(offset), HALF) };
        noted(code, || self.spdk_has.borrow_mut().push(offset))
    }
    fn unregister(&self, offset: usize) -> i32 {
        // SAFETY: registered by the case, and no command names it.
        let code = unsafe { self.bench.spdk.spdk_mem_unregister(self.pages.at(offset), HALF) };
        noted(code, || strike(&self.spdk_has, offset))
    }
    fn map(&self, offset: usize) -> i32 {
        noted(self.dpdk.map(self.pages.at(offset), HALF), || self.dpdk_has.borrow_mut().push(offset))
    }
    fn unmap(&self, offset: usize) -> i32 {
        noted(self.dpdk.unmap(self.pages.at(offset), HALF), || strike(&self.dpdk_has, offset))
    }
    /// Ends DPDK's registration, with nothing left of SPDK's.
    fn end(self) -> Result<(), Stop> {
        self.known.set(false);
        self.dpdk.unregister(&self.pages)
    }
}

impl<A: Armed> Drop for Both<'_, '_, A> {
    fn drop(&mut self) {
        for offset in self.dpdk_has.take() {
            // Refused where the container has it no more: DPDK's record then stays for good.
            let _ = self.dpdk.unmap(self.pages.at(offset), HALF);
        }
        for offset in self.spdk_has.take() {
            self.unregister(offset);
        }
        if self.known.get() {
            let _ = self.dpdk.unregister(&self.pages);
        }
    }
}

/// Whether a read into `offset` of `pages` lands; the read itself always ends well.
fn lands<A: Armed>(on: &Attached<'_, '_, A>, pages: &Pages, offset: usize) -> Result<bool, Stop> {
    let queue = on.queue(16, 16)?;
    let own = on.memory(on.block())?;
    same("a read into the env layer's memory", queue.read_now(0, 1, own.at(0))?, Io::DONE)?;
    let wanted = own.bytes();
    // Unlike the block at its first byte, whatever that is.
    let mark = if wanted[0] == MARK { !MARK } else { MARK };
    pages.fill(offset, on.block(), mark);
    same("a read into the range", queue.read_now(0, 1, pages.at(offset))?, Io::DONE)?;
    let got = pages.read(offset, on.block());
    require(got == wanted || got.iter().all(|b| *b == mark), || "half a block landed".into())?;
    Ok(got == wanted)
}

/// Whatever `checks` finds, the controller is detached after them.
fn while_attached<A: Armed>(on: Attached<'_, '_, A>, checks: impl FnOnce(&Attached<'_, '_, A>) -> Result<(), Stop>) -> Result<(), Stop> {
    let found = checks(&on);
    let detached = on.detach();
    found.and(detached)
}

/// With a drive attached: whichever library unmaps first takes the range from the other.
pub(crate) fn shared_map<A: Armed>(on: &Attached<'_, '_, A>, dpdk: &Sharing<'_, A::World>) -> Result<(), Stop> {
    if !on.is_on_the_bus() {
        return Err(Stop::Absent("a controller over TCP uses no map".into()));
    }
    let both = Both::new(on.bench, dpdk, 4)?;
    let (one, two, three) = (0, HALF, 3 * HALF);

    same("DPDK maps, then SPDK", (both.map(one), both.register(one)), (0, 0))?;
    same("the drive reaches it", lands(on, &both.pages, one)?, true)?;
    // DPDK records a range it maps twice as two, where nothing else is recorded: the second
    // unmap tells that the first left nothing to take away.
    same("DPDK maps it again", both.map(one), 0)?;
    let taken = (both.unmap(one), both.unmap(one));
    same("DPDK takes it back, from SPDK too", taken, (0, libc::EIO))?;
    same("SPDK's end of it", both.unregister(one), 0)?;

    same("SPDK maps, then DPDK", (both.register(two), both.map(two)), (0, 0))?;
    same("the drive reaches that", lands(on, &both.pages, two)?, true)?;
    same("SPDK takes it back", both.unregister(two), 0)?;
    // DPDK's record stays, for the kernel has nothing to take away.
    let late = (both.unmap(two), both.unmap(two));
    same("DPDK's unmap then, and another", late, (libc::EIO, libc::EIO))?;

    // Behind that record, and beside none, a range mapped twice is recorded once.
    same("DPDK maps the third, then SPDK", (both.map(three), both.register(three), both.map(three)), (0, 0, 0))?;
    same("the drive reaches the third", lands(on, &both.pages, three)?, true)?;
    let taken = (both.unmap(three), both.unmap(three));
    same("DPDK takes the third back", taken, (0, libc::EINVAL))?;
    same("SPDK's end of the third", both.unregister(three), 0)?;
    both.end()
}

/// With no drive attached SPDK maps nothing yet. The first attach maps what is registered, in the
/// order it was, up to the first range that DPDK has mapped; the last detach unmaps all of it.
pub(crate) fn attach_over_a_shared_map<A: Armed>(bench: &Bench<'_, A>, rig: &Controller, dpdk: &Sharing<'_, A::World>) -> Result<(), Stop> {
    let both = Both::new(bench, dpdk, 3)?;
    let (first, second, last) = (2 * HALF, HALF, 0);
    for offset in [first, second, last] {
        same("a registration", both.register(offset), 0)?;
    }
    same("DPDK maps the second", both.map(second), 0)?;
    while_attached(Attached::new(bench, rig)?, |on| {
        if !on.is_on_the_bus() {
            return Err(Stop::Absent("a controller over TCP uses no map".into()));
        }
        let reached = [lands(on, &both.pages, first)?, lands(on, &both.pages, second)?, lands(on, &both.pages, last)?];
        same("what the drive reaches, in the order of registration", reached, [true, true, false])?;
        same("DPDK maps the last", both.map(last), 0)?;
        same("the drive reaches it", lands(on, &both.pages, last)?, true)
    })?;
    let left = (both.unmap(second), both.unmap(last));
    same("DPDK's unmaps after the detach", left, (libc::EIO, libc::EIO))?;
    for offset in [first, second, last] {
        same("the end of a registration", both.unregister(offset), 0)?;
    }
    both.end()
}
