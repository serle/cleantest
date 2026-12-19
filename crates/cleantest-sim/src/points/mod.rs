//! Points and their actions. The fault vocabulary: one map of points,
//! `world.faults: { <point>: <fault> }`.
//!
//! A point is one entry of a part's catalogue (`fs.sync_all`, `fs.file.read`, `shm.create`):
//! one method a SUT calls, counted once each time it enters it. Or a library's site
//! (`store.save`), a call the library labelled with `w.at(sites::SAVE)`. A fault holds
//! one action: `fail: <ERRNO>` with the selectors `nth:`, `after:`, `times:`, `path:` and
//! `optional:`, in the test process (a child's world refuses a call one would match), and with
//! `of:` in one process of a run on simulated time; or `park: true` or `kill: true` with `of:`, `thread:`,
//! `nth:`, `times:` and `optional:`, in a child. A point takes one fault or a list of them. Every errno is checked against the
//! entry's catalogue row at load: a fault the call cannot produce in a correct program is refused.
//!
//! When a call matches several faults it is counted in each; the faults on its site are tried
//! before the faults on its entry (the more specific point first), each group in the order
//! `world.faults` declares them, and the first whose condition holds fires. Concurrent calls are
//! counted in the order they reach the world: the count and the choice are one step, under one
//! lock, so "the Nth call" and `times:` mean one order whatever the threads.

mod arrival;
mod decl;
mod durability;
mod engine;
mod hooks;
mod sites;
mod wire;

pub use self::sites::site_entry;
pub(crate) use self::{
    arrival::{Declared, KillAt, Participant},
    decl::FaultsDecl,
    durability::Flush,
    engine::{Faults, Foreign, Transfer, point_index},
    hooks::Hooks,
    sites::is_part_name,
    wire::{WHOLE, WireFaults, parts_of},
};
