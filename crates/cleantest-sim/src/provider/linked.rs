//! The blocks this test binary links: every `library_fakes!` block of every crate the test names,
//! found through one link-time list; under Miri, which reads no link section, the blocks a test
//! handed its scenario.
//!
//! ```text
//!  library_fakes! { name: PROVIDERS, .. }  ──link──▶  PROVIDERS list  ──▶  linked()
//!  Scenario::with_providers(&[&PROVIDERS]) ──(Miri)──▶  HANDED       ──▶  linked()
//! ```

use core::{
    ptr,
    sync::atomic::{AtomicPtr, Ordering},
};
use std::{
    boxed::Box,
    collections::{BTreeMap, HashMap},
    path::PathBuf,
    string::String,
    sync::{Mutex, PoisonError},
    vec::Vec,
};

use worldports::{LibraryCalls, LibraryRow};

use super::{
    conformance::calls::CALLS,
    rows::{LibraryRows, ProbeRow, Providers},
};
use crate::device::CardRow;

/// The link-time list of blocks; `library_fakes!` adds its block to it.
#[cfg(feature = "sites")]
#[doc(hidden)]
#[linkme::distributed_slice]
pub static PROVIDERS: [&'static Providers];

/// Links one block: `library_fakes!` writes the call. Without the `sites` feature (and under
/// Miri) nothing is linked, and a test hands its blocks to its scenario.
#[cfg(feature = "sites")]
#[doc(hidden)]
#[macro_export]
macro_rules! __link_providers {
    ($name:ident) => {
        #[cfg(not(miri))]
        const _: () = {
            #[$crate::__private::linkme::distributed_slice($crate::__private::PROVIDERS)]
            #[linkme(crate = $crate::__private::linkme)]
            static __CT_LINKED: &'static $crate::provider::Providers = &$name;
        };
    };
}

/// Links one block: without the `sites` feature nothing is linked.
#[cfg(not(feature = "sites"))]
#[doc(hidden)]
#[macro_export]
macro_rules! __link_providers {
    ($name:ident) => {};
}

/// The blocks a test handed over (`with_providers`): what Miri has in place of the link-time list.
static HANDED: Mutex<Handed> = Mutex::new(Handed {
    blocks: Vec::new(),
    indexes: Vec::new(),
});

struct Handed {
    blocks: Vec<&'static Providers>,
    /// Every index there was: a call may still read one that a hand-over has replaced.
    indexes: Vec<&'static Index>,
}

/// Hands blocks to every world this process builds from now on: what a Miri test does, since Miri
/// reads no link section. A block handed twice counts once.
#[doc(hidden)]
pub fn hand_over(blocks: &[&'static Providers]) {
    let mut handed = HANDED.lock().unwrap_or_else(PoisonError::into_inner);
    let before = handed.blocks.len();
    for block in blocks {
        if !handed.blocks.iter().any(|b| ptr::eq(*b, *block)) {
            handed.blocks.push(block);
        }
    }
    if handed.blocks.len() > before {
        // Made under the same lock, so one of the blocks before cannot be stored after this.
        INDEX.store(ptr::null_mut(), Ordering::Release);
    }
}

/// Holds the list of handed blocks across a fork, so a child never finds it locked.
pub(crate) fn hold_for_fork() -> impl Sized {
    HANDED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Every block this binary links, then every block a test handed over, each once.
pub(crate) fn linked() -> Vec<&'static Providers> {
    with_handed(&HANDED.lock().unwrap_or_else(PoisonError::into_inner).blocks)
}

fn with_handed(handed: &[&'static Providers]) -> Vec<&'static Providers> {
    let mut all: Vec<&'static Providers> = Vec::new();
    #[cfg(all(feature = "sites", not(miri)))]
    all.extend(PROVIDERS.iter().copied());
    for block in handed {
        if !all.iter().any(|b| ptr::eq(*b, *block)) {
            all.push(block);
        }
    }
    all
}

/// The block that simulates `file`: the one that gives it a part, or else one that states it
/// with none. The count is of the blocks that give it a part.
pub(crate) fn rows_of(list: &[&'static Providers], file: &str) -> Option<(&'static LibraryRows, &'static Providers, usize)> {
    let all = || list.iter().flat_map(|p| p.libraries().iter().filter(move |l| l.file == file).map(move |l| (l, *p)));
    let parts = all().filter(|(l, _)| l.has_part()).count();
    all().find(|(l, _)| l.has_part()).or_else(|| all().next()).map(|(l, p)| (l, p, parts))
}

/// Every table of calls there is: the ones `library_calls!` linked, then the ones the linked
/// blocks list under `calls:` (under Miri the only ones).
fn tables(blocks: Vec<&'static Providers>) -> Vec<&'static LibraryCalls> {
    let mut all: Vec<&'static LibraryCalls> = Vec::new();
    if !cfg!(miri) {
        all.extend(LibraryCalls::linked());
    }
    for block in blocks {
        for table in block.calls().unwrap_or_default() {
            if !all.iter().any(|t| ptr::eq(*t, table)) {
                all.push(table);
            }
        }
    }
    all
}

/// Each entry of the tables of calls: its place among all their rows, and its row.
type Index = HashMap<&'static str, (usize, &'static LibraryRow)>;

/// The index of the tables as they stand, null until it is asked for and after a hand-over.
/// Every call into a library reads it, so it is read without a lock; an index is never freed, and
/// a process makes one, and one more for each hand-over of a new block.
static INDEX: AtomicPtr<Index> = AtomicPtr::new(ptr::null_mut());

fn index() -> &'static Index {
    let made = INDEX.load(Ordering::Acquire);
    // SAFETY: the pointer is null or a leaked box's, which no one writes to or frees.
    if let Some(index) = unsafe { made.as_ref() } {
        return index;
    }
    let mut handed = HANDED.lock().unwrap_or_else(PoisonError::into_inner);
    let mut index = Index::new();
    for (place, row) in tables(with_handed(&handed.blocks)).into_iter().flat_map(LibraryCalls::rows).enumerate() {
        index.entry(row.entry()).or_insert((place, row));
    }
    let index = Box::leak(Box::new(index));
    INDEX.store(index, Ordering::Release);
    handed.indexes.push(index);
    index
}

/// The row of `entry` in the tables of calls, with its place among all their rows.
pub(crate) fn call_row(entry: &str) -> Option<(usize, &'static LibraryRow)> {
    index().get(entry).copied()
}

/// The rows of the calls a user's binary links: every table but the conformance suites' own, which
/// cleantest and worldports link into every test binary and no user tests.
pub(crate) fn user_rows() -> impl Iterator<Item = &'static LibraryRow> {
    const WORLDPORTS_SUITE: [&str; 4] = ["suite.post", "suite.take", "suite.flush", "suite.ask"];
    tables(linked())
        .into_iter()
        .map(LibraryCalls::rows)
        .filter(|rows| {
            let entries = || rows.iter().map(LibraryRow::entry);
            !entries().eq(CALLS.rows().iter().map(LibraryRow::entry)) && !entries().eq(WORLDPORTS_SUITE)
        })
        .flatten()
}

/// Every engine the linked blocks list, in link order.
pub(crate) fn card_rows() -> Vec<&'static CardRow> {
    linked().into_iter().flat_map(Providers::cards).collect()
}

/// The probes the linked blocks declare, each with the crate-given name; a name two blocks
/// declare is listed once, and its first row answers.
pub(crate) fn probes() -> Vec<&'static ProbeRow> {
    let mut all: Vec<&'static ProbeRow> = Vec::new();
    for block in linked() {
        for row in block.probes() {
            if !all.iter().any(|r| r.name == row.name) {
                all.push(row);
            }
        }
    }
    all
}

/// The crate whose block declares the probe `name`.
#[doc(hidden)]
#[must_use]
pub fn probe_crate(name: &str) -> Option<&'static str> {
    linked().into_iter().find(|b| b.probes().iter().any(|r| r.name == name)).map(Providers::krate)
}

/// The names of the linked probes, in link order.
#[doc(hidden)]
#[must_use]
pub fn probe_names() -> Vec<&'static str> {
    probes().into_iter().map(|r| r.name).collect()
}

/// The answers kept: a probe runs at most once in a process, unless the host is a fake one.
static ANSWERS: Mutex<BTreeMap<&'static str, bool>> = Mutex::new(BTreeMap::new());

/// What the linked probe `name` answers: `None` when no linked block declares it. The probe
/// runs the first time its name is asked for, and its answer is kept; under a fake host
/// (`with_host_root`) it runs each time, since the host it looks at is the caller's.
#[doc(hidden)]
#[must_use]
pub fn probe(name: &str) -> Option<bool> {
    let row = probes().into_iter().find(|r| r.name == name)?;
    if crate::capability::has_host_root() {
        return Some((row.probe)());
    }
    if let Some(kept) = ANSWERS.lock().unwrap_or_else(PoisonError::into_inner).get(row.name) {
        return Some(*kept);
    }
    // Run with the answers unlocked: a probe may take its time, and may build nothing of the world.
    let answer = (row.probe)();
    Some(*ANSWERS.lock().unwrap_or_else(PoisonError::into_inner).entry(row.name).or_insert(answer))
}

/// The software device a linked crate states for `file`: the one probe of the block that states
/// the file and gives it no part. `None` when no linked block states one.
pub(crate) fn software_device(file: &str) -> Option<&'static ProbeRow> {
    linked()
        .into_iter()
        .find_map(|block| match (block.libraries().iter().find(|l| l.file == file && !l.has_part()), block.probes()) {
            (Some(_), [one]) => Some(one),
            _ => None,
        })
}

/// A path of the host a probe looks at: `path` itself, or `path` under the fake host's directory
/// while a test reads one as `/`.
#[doc(hidden)]
#[must_use]
pub fn host_path(path: &str) -> PathBuf {
    crate::capability::host(path)
}

/// The files the linked blocks simulate (give a part), for a message.
pub(crate) fn simulated_files() -> Vec<String> {
    let mut all: Vec<String> = Vec::new();
    for block in linked() {
        for l in block.libraries().iter().filter(|l| l.has_part()) {
            if !all.iter().any(|f| f == l.file) {
                all.push(String::from(l.file));
            }
        }
    }
    all
}
