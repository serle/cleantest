//! [`LinkMap`]: which of a world's simulated library files are in the process, and in what order
//! they came. The loader and the simulated libraries themselves add to it.

use core::sync::atomic::{AtomicU32, Ordering};
use std::{boxed::Box, sync::Arc, vec::Vec};

use crate::provider::{self, Libraries};

/// The bit of a slot saying the library was opened `GLOBAL`.
const GLOBAL: u32 = 1;

/// The simulated files of one world that are in its process.
#[derive(Debug)]
pub(crate) struct LinkMap {
    libraries: Arc<Libraries>,
    /// Per served library (by token, the main program's slot unused): 0 while it is not
    /// opened, else its place in open order shifted left once, with [`GLOBAL`] set when an
    /// open asked for the global scope.
    opened: Box<[AtomicU32]>,
    /// The next place in open order, from 1.
    order: AtomicU32,
}

impl LinkMap {
    /// The map of a world that has opened nothing.
    pub(crate) fn new(libraries: &Arc<Libraries>) -> Self {
        Self {
            libraries: Arc::clone(libraries),
            opened: (0..=libraries.len()).map(|_| AtomicU32::new(0)).collect(),
            order: AtomicU32::new(1),
        }
    }
    /// Copies what `parent` has open: a forked child's memory holds it all. What either opens
    /// later is its own.
    pub(crate) fn take_from(&self, parent: &Self) {
        for (raw, slot) in self.opened.iter().enumerate() {
            slot.store(parent.slot(raw), Ordering::Relaxed);
        }
        self.order.store(parent.order.load(Ordering::Relaxed), Ordering::Relaxed);
    }
    fn mark(&self, raw: usize, global: bool) {
        let Some(slot) = self.opened.get(raw) else { return };
        let bit = if global { GLOBAL } else { 0 };
        // A place is drawn only for a library not yet opened, so repeat opens never use up the
        // order. Two racing first opens draw one each and the loser's goes unused: the order
        // stays strict.
        if slot.load(Ordering::Acquire) == 0 {
            let place = (self.order.fetch_add(1, Ordering::Relaxed) << 1) | bit;
            if slot.compare_exchange(0, place, Ordering::AcqRel, Ordering::Acquire).is_ok() {
                return;
            }
        }
        slot.fetch_or(bit, Ordering::AcqRel);
    }
    /// The slot of synthetic library `raw`: 0 while it is not opened.
    fn slot(&self, raw: usize) -> u32 {
        self.opened.get(raw).map_or(0, |s| s.load(Ordering::Acquire))
    }
    /// Marks `raw` opened with every file it needs, each once, as a loader loads what an object
    /// lists as needed; the calling thread has then opened each in this world.
    pub(crate) fn open(&self, raw: usize, global: bool) {
        let mut todo = Vec::from([raw]);
        let mut done: Vec<usize> = Vec::new();
        while let Some(raw) = todo.pop() {
            if done.contains(&raw) {
                continue;
            }
            done.push(raw);
            let Some(s) = self.libraries.simulated_at(raw) else { continue };
            self.mark(raw, global);
            provider::opened(&self.libraries, s.rows.file);
            todo.extend(s.rows.needs.iter().filter_map(|need| self.libraries.find(need)).map(|(raw, _)| raw));
        }
    }
    /// Whether the simulated library `raw` is in the link map: present at start-up, or opened.
    pub(crate) fn holds(&self, raw: usize) -> bool {
        self.libraries.simulated_at(raw).is_some_and(|s| s.preloaded) || self.slot(raw) != 0
    }
    /// The simulated libraries in the link map, in the real linker's order: those present at
    /// start-up, then those opened, in the order of their first open. With `global_only`, only
    /// those in the global scope: present at start-up, or opened `GLOBAL`.
    pub(crate) fn simulated(&self, global_only: bool) -> Vec<usize> {
        let mut preloaded = Vec::new();
        let mut opened = Vec::new();
        for (raw, s) in self.libraries.live() {
            let slot = self.slot(raw);
            if s.preloaded {
                preloaded.push(raw);
            } else if slot != 0 && (!global_only || slot & GLOBAL != 0) {
                opened.push((slot >> 1, raw));
            }
        }
        opened.sort_unstable();
        preloaded.extend(opened.into_iter().map(|(_, raw)| raw));
        preloaded
    }
}
