//! Whose memory a thread may touch. The processes of a run share one address space, so an
//! address one of them left in shared memory would work in another, where a real process finds
//! nothing or something else. Where the CPU has protection keys each process's mappings carry its
//! own, and its threads have only that one open.
//!
//! ```text
//!   a thread of `reader`, in the program's code     only `reader`'s mappings
//!                         in a call of the world    every one: the world moves bytes for others
//! ```
//!
//! No key exists until a second process does, so a test of one process has none. The CPU has 15:
//! the mappings of a process that gets none are open to all, and only the search for addresses in
//! shared memory (`Addresses`) speaks for them.

use core::ffi::c_int;
use std::{
    string::String,
    sync::{Arc, Mutex, MutexGuard, PoisonError, Weak},
    vec::Vec,
};

use super::{Process, home};
use crate::alloc_depth::touch_only;
use cleantest_process::protect::{self, Key};

/// One process's key.
struct Owner {
    /// The process's number.
    number: u64,
    /// Whether it leads its machine: the test's own thread, at home nowhere, may use its memory.
    leads: bool,
    process: Weak<Process>,
    key: Key,
}

static OWNERS: Mutex<Vec<Owner>> = Mutex::new(Vec::new());

fn owners() -> MutexGuard<'static, Vec<Owner>> {
    OWNERS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Gives `process` a key, if one is left; says whether it has one only now.
pub(crate) fn give(process: &Arc<Process>) -> bool {
    let mut owners = owners();
    if owners.iter().any(|o| o.number == process.number) {
        return false;
    }
    let Some(key) = Key::allocate() else { return false };
    owners.push(Owner {
        number: process.number,
        leads: process.leads,
        process: Arc::downgrade(process),
        key,
    });
    true
}

/// Takes the key of process `number` back: none of its mappings carries it any more.
pub(crate) fn take_back(number: u64) {
    if protect::in_use() {
        owners().retain(|o| o.number != number);
    }
}

/// Puts the key of process `number`, if it has one, on the pages of `[at, at + len)`.
///
/// # Safety
///
/// The run is mapped, with protection `prot`, and only that process's threads use it.
pub(crate) unsafe fn cover(number: u64, at: usize, len: usize, prot: c_int) {
    if !protect::in_use() {
        return;
    }
    if let Some(owner) = owners().iter().find(|o| o.number == number) {
        // SAFETY: the caller's contract; the process's threads have the key open, and so has
        // every thread in a call of the world. Pages it refuses stay open to all.
        let _ = unsafe { owner.key.cover(at, len, prot) };
    }
}

/// Whose memory address `at` is, as a message names it, on any machine whose processes have keys.
pub(crate) fn owner_of(at: usize) -> Option<String> {
    let processes: Vec<_> = owners().iter().filter_map(|o| o.process.upgrade()).collect();
    processes.iter().find_map(|p| p.machine.owner_of(at))
}

/// From here the calling thread's program code touches only the memory of the process it is at
/// home in, and of none. Nothing when no process ever had a key.
pub(crate) fn keep_to_own() {
    if !protect::in_use() {
        return;
    }
    let number = home::number();
    let own = |o: &&Owner| if number == 0 { o.leads } else { o.number == number };
    let keys = owners().iter().filter(own).fold(0, |keys, o| keys | o.key.bits());
    touch_only(keys);
}
