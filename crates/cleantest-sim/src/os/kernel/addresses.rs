//! Addresses that mean nothing in another process. A run's processes share one address space, so
//! one stored in shared memory would work there, and only there:
//!
//! ```text
//!   `writer` maps /board at A     `reader` maps it at B
//!     word 8 = A + 64       ──►     reads word 8, follows it: in a run, `writer`'s own bytes
//! ```
//!
//! So a dead process's addresses are never mapped again while its machine lives, and the shared
//! pages are searched for a word that is an address, when a process lets go of them and when it
//! ends. What the search can miss: a word overwritten since, and one no longer in memory.

use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::{
    borrow::ToOwned,
    collections::BTreeSet,
    format,
    ops::Range,
    panic::Location,
    ptr,
    string::String,
    sync::{Mutex, MutexGuard, PoisonError},
    vec,
    vec::Vec,
};

use worldports::{Prot, Vma};

use super::SimKernel;
use crate::world::{Machine, keys};
use cleantest_process::{kernel as raw, protect::uncover};

/// The least number taken for an address, and the first past the greatest: Linux maps programs,
/// heaps, stacks and libraries between them, and counts and sizes are mostly below.
const LIKELY: Range<u64> = 1 << 32..1 << 47;

/// The most words of one mapping looked up: shared memory full of numbers in that range is data.
const LOOKED_UP: usize = 4096;

/// What a machine knows of its processes' addresses.
#[derive(Default)]
pub(crate) struct Addresses {
    /// Whether a second process ever ran on it. Until then nothing is searched or kept.
    several: AtomicBool,
    /// Where dead processes had memory mapped, and which: mapped to nothing until the machine
    /// ends.
    spent: Mutex<Vec<(Range<usize>, String)>>,
    /// The words a test said hold an address on purpose: in what object, and where in it.
    allowed: Mutex<Vec<(String, Range<u64>)>>,
    /// The words reported.
    reported: Mutex<BTreeSet<(String, u64)>>,
}

fn locked<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Addresses {
    pub(crate) fn allow(&self, object: &str, offsets: Range<u64>) {
        locked(&self.allowed).push((object.to_owned(), offsets));
    }
    /// Whether the address at `offset` of `object` is one to report, which it is once.
    fn is_news(&self, object: &str, offset: u64) -> bool {
        let allowed = locked(&self.allowed).iter().any(|(name, offsets)| name == object && offsets.contains(&offset));
        !allowed && locked(&self.reported).insert((object.to_owned(), offset))
    }
    /// Gives the addresses of the dead back to the kernel: the machine has ended.
    pub(crate) fn end(&self) {
        for (range, _) in locked(&self.spent).drain(..) {
            // SAFETY: a run of this machine's, mapped to nothing since its process died; no
            // reference points into it.
            let _ = unsafe { raw::munmap(ptr::without_provenance_mut(range.start), range.len()) };
        }
    }
}

impl Machine {
    /// Whose memory address `at` is, as a message names it: a process's on the machine, or a dead
    /// one's.
    pub(crate) fn owner_of(&self, at: usize) -> Option<String> {
        let living = self.processes().into_iter().find(|p| p.has_mapped(at)).map(|p| p.shown());
        living.or_else(|| self.dead_owner_of(at))
    }
    /// The dead process that had memory at address `at`, as a message names it.
    pub(crate) fn dead_owner_of(&self, at: usize) -> Option<String> {
        let spent = locked(&self.addresses.spent);
        spent.iter().find(|(range, _)| range.contains(&at)).map(|(_, whose)| format!("{whose}, which has ended"))
    }
}

impl SimKernel {
    /// The process is one of several from here: its mappings are its own, where the CPU can tell.
    pub(crate) fn keep_apart(&self) {
        let process = self.process();
        process.machine.addresses.several.store(true, Ordering::Relaxed);
        if !keys::give(process) {
            return;
        }
        for (at, len) in self.mapped() {
            // The record says how a run was mapped, and part of it may have been protected since.
            for (run, area) in areas(at, len) {
                // SAFETY: the kernel has just said that the run is mapped so; it is this
                // process's, whose threads alone use it.
                unsafe { keys::cover(process.number, run.start, run.len(), area.prot.bits()) };
            }
        }
    }
    /// The machine ends with this process, which led it: what it still has mapped is open to all.
    pub(crate) fn no_longer_apart(&self) {
        let process = self.process();
        if !process.machine.addresses.several.load(Ordering::Relaxed) {
            return;
        }
        for (at, len) in self.mapped() {
            for (run, area) in areas(at, len) {
                // SAFETY: the kernel has just said that the run is mapped so.
                let _ = unsafe { uncover(run.start, run.len(), area.prot.bits()) };
            }
        }
        keys::take_back(process.number);
    }
    /// Every run the process has mapped.
    fn mapped(&self) -> Vec<(usize, usize)> {
        let mut runs: Vec<_> = self.regions().iter().map(|(at, r)| (*at, r.len)).collect();
        runs.extend(self.kept_regions().iter().map(|(at, len, _)| (*at, *len)));
        runs.extend(self.process().maps.list().into_iter().map(|m| (m.addr, m.len)));
        runs
    }
    /// Maps nothing at `[at, at + len)`, which the dead process had mapped, until the machine ends.
    ///
    /// # Safety
    ///
    /// The run is the process's own, and every thread that could reach it has left for good.
    pub(super) unsafe fn spend(&self, at: usize, len: usize) {
        let process = self.process();
        let nothing = libc::MAP_PRIVATE | libc::MAP_ANONYMOUS | libc::MAP_NORESERVE | libc::MAP_FIXED;
        // SAFETY: the caller's contract: the run is replaced, and nothing points into it.
        if unsafe { raw::mmap(at, len, libc::PROT_NONE, nothing, None, 0) }.is_ok() {
            locked(&process.machine.addresses.spent).push((at..at + len, process.shown()));
            return;
        }
        // Out of mappings, say: the memory still goes, though its addresses may be given again.
        // SAFETY: as above.
        let _ = unsafe { raw::munmap(ptr::without_provenance_mut(at), len) };
    }
    /// Reports each word of the shared pages of `[at, at + len)`, a run the process has mapped of
    /// `object`, that is an address: the test fails with it at its end.
    pub(super) fn search(&self, at: usize, len: usize, object: &str) {
        let process = self.process();
        let machine = &process.machine;
        if !machine.addresses.several.load(Ordering::Relaxed) {
            return;
        }
        let mut found = Vec::new();
        for (run, area) in areas(at, len) {
            if !area.shared || !area.prot.contains(Prot::READ) {
                continue;
            }
            let start = run.start;
            // SAFETY: the kernel has just said that the run is mapped and readable; the threads of
            // the run that could unmap it or cut its file short stand still.
            let likely = unsafe { likely_addresses(run) };
            for (word, to) in likely.into_iter().take(LOOKED_UP) {
                let offset = area.offset + (word - start) as u64 + (start - area.range.start) as u64;
                if matches!(raw::procmap_query(to), Ok(Some(_))) && machine.addresses.is_news(object, offset) {
                    let whose = machine.owner_of(to).unwrap_or_else(|| "the program's own memory".to_owned());
                    found.push(format!("{offset} (into {whose})"));
                }
            }
        }
        if found.is_empty() {
            return;
        }
        let why = format!(
            "`{object}` is shared memory, and holds an address at byte {}: another process maps it elsewhere, where the address means nothing. Store an offset into the object; a word that is an address on purpose is named with `w.machine().allow_addresses(\"{object}\", bytes)`",
            found.join(", ")
        );
        process.journal.decline("memory", format!("an address stored in `{object}`"), why, Location::caller());
    }
    /// As [`search`](Self::search), of a run in the record of mappings.
    pub(super) fn search_mapped(&self, at: usize, len: usize) {
        let maps = &self.process().maps;
        if self.process().machine.addresses.several.load(Ordering::Relaxed)
            && let Some(backing) = maps.backing_at(at)
        {
            self.search(at, len, &self.fs().object_name(&backing));
        }
    }
    /// [`search`](Self::search)es everything the process has mapped.
    pub(crate) fn search_all(&self) {
        let regions = self.regions().iter().map(|(at, r)| (*at, r.len, r.name.clone())).collect::<Vec<_>>();
        for (at, len, name) in regions {
            self.search(at, len, &name);
        }
        for map in self.process().maps.list() {
            self.search(map.addr, map.len, &self.fs().object_name(&map.backing));
        }
    }
}

/// The parts of `[at, at + len)` that are mapped, each with the area of the kernel's it is in.
fn areas(at: usize, len: usize) -> Vec<(Range<usize>, Vma)> {
    let (mut from, end) = (at, at.saturating_add(len));
    let mut found = vec![];
    while from < end {
        let Ok(Some(area)) = raw::procmap_query(from) else { break };
        let to = area.range.end.min(end);
        found.push((from..to, area));
        from = to;
    }
    found
}

/// The words of the pages of `run` in memory whose value may be an address: where each is, and
/// the value.
///
/// # Safety
///
/// The run is whole pages, mapped and readable, and its file is cut no shorter meanwhile.
unsafe fn likely_addresses(run: Range<usize>) -> Vec<(usize, usize)> {
    let page = raw::page_size();
    let mut present = vec![0_u8; run.len().div_ceil(page)];
    // A page that is not in memory was never written, or lies past the end of a file cut short,
    // where a read is `SIGBUS`.
    if raw::mincore(ptr::with_exposed_provenance_mut(run.start), run.len(), &mut present).is_err() {
        return vec![];
    }
    let pages = present.into_iter().enumerate().filter(|(_, there)| there & 1 != 0).map(|(n, _)| run.start + n * page);
    let words = pages.flat_map(|from| (from..from + page).step_by(size_of::<u64>()));
    let value = |at: usize| {
        let word = ptr::with_exposed_provenance::<AtomicU64>(at);
        // SAFETY: the caller's run is mapped and readable, the page in memory, and the word
        // aligned; other threads of the run stand still, and another process's write is atomic
        // to this load.
        let value = unsafe { &*word }.load(Ordering::Relaxed);
        LIKELY.contains(&value).then(|| usize::try_from(value).ok().map(|to| (at, to))).flatten()
    };
    words.filter_map(value).collect()
}
