//! The machine takes back what a dead process held: what it had on the cards, its mappings, then
//! its descriptors, as the kernel ends an address space and a table of files. No destructor of the
//! program's runs; what it wrote in memory and files it shared stays as it was.

use std::{
    collections::BTreeMap,
    mem,
    os::fd::{AsFd as _, FromRawFd as _, OwnedFd, RawFd},
    sync::PoisonError,
    vec::Vec,
};

use super::SimKernel;
use crate::world::keys;

impl SimKernel {
    /// Gives the process the descriptors it is started with, each at its number.
    pub(crate) fn inherited(&self, handed: Vec<(OwnedFd, RawFd)>) {
        let mut at: BTreeMap<RawFd, OwnedFd> = BTreeMap::new();
        for (fd, number) in handed {
            self.objects().sending(fd.as_fd());
            at.insert(number, fd);
        }
        *self.process().inherited.lock().unwrap_or_else(PoisonError::into_inner) = at;
    }
    /// Takes back everything the process held.
    pub(crate) fn release(&self) {
        let process = self.process();
        self.search_all();
        // Before its memory goes, which a card may be told to read until then.
        process.machine.cards.process_ends(process.id());
        process.machine.memories.process_ends(process.id());
        let programs = self.network().leave(process.id());
        drop(programs);
        process.library.forget();
        for (at, region) in mem::take(&mut *self.regions()) {
            self.taken(at, region.len);
        }
        for (at, len, name) in mem::take(&mut *self.kept_regions()) {
            self.search(at, len, &name);
            self.taken(at, len);
        }
        for map in process.maps.list() {
            self.taken(map.addr, map.len);
        }
        process.maps.clear();
        keys::take_back(process.number);
        process.journal.forget_regions();
        let inherited = mem::take(&mut *process.inherited.lock().unwrap_or_else(PoisonError::into_inner));
        for fd in inherited.into_values() {
            let _ = self.let_go(fd);
        }
        let held = process.holds.take();
        self.fds().clear();
        for number in held {
            // SAFETY: the process holds the descriptor, recorded until it closes, so it is open; its
            // owner belongs to a thread that has left for good, so nothing closes or uses the
            // number again.
            let fd = unsafe { OwnedFd::from_raw_fd(number) };
            let _ = self.let_go(fd);
        }
    }
    /// Takes away `len` bytes at `at`, a run the dead process had mapped, and its addresses.
    fn taken(&self, at: usize, len: usize) {
        self.process().machine.network.unmapped(at, len);
        // SAFETY: the process's own run, recorded until it unmaps it; every thread that could
        // reach it has left for good.
        unsafe { self.spend(at, len) };
    }
}
