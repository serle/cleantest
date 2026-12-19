//! What the world keeps of each GPU beside its memory: its BAR1 account, its fault and
//! the silent window before the loss shows, and whether its atomics on host memory
//! are atomic with the host's.
//!
//! ```text
//!  gpu: { bar1: 8GiB, host_native_atomics: false }      the inventory's values
//!  charge_bar1(gpu, n)  ── Bar1Charge (given back on drop) | Bar1Error
//!  fault(gpu, silent)   ── health: Healthy → Silent { until } → Lost
//! ```

use core::time::Duration;
use std::{
    collections::BTreeMap,
    format,
    string::String,
    sync::{Arc, MutexGuard, PoisonError, Weak},
};

use worldports::Timestamp;

use super::{Memories, Rules};
use crate::sched::{core::Core, run};

/// What the inventory says of one GPU.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Gpu {
    pub(crate) uuid: String,
    pub(crate) rules: Rules,
    /// Its BAR1 aperture in bytes.
    pub(crate) bar1: u64,
    /// Its atomics on host memory are atomic with the host's (not over `PCIe`, as measured on an L4).
    pub(crate) native_atomics: bool,
}

impl Gpu {
    /// The BAR1 of a GPU with resizable BAR, as measured on an L4; `bar1:` gives another.
    pub(crate) const BAR1: u64 = 8 << 30;
}

/// One GPU's world-kept account.
#[derive(Default, Debug)]
pub(crate) struct Account {
    bar1_used: u64,
    /// When it faulted, and when the silent window ends.
    fault: Option<Timestamp>,
}

/// Whether a GPU still works, as its library's calls would show it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum Health {
    /// It works.
    Healthy,
    /// It has faulted, and its calls still answer success until `until`: the faulted work's
    /// lanes may still write.
    Silent {
        /// When the loss shows.
        until: Timestamp,
    },
    /// Lost: every call of its library answers the sticky error, its releases included.
    Lost,
}

/// A charge against a GPU's BAR1, given back when it drops.
#[derive(Debug)]
#[must_use = "the charge is given back when it drops"]
pub struct Bar1Charge {
    world: Weak<Memories>,
    gpu: String,
    bytes: u64,
}

impl Drop for Bar1Charge {
    fn drop(&mut self) {
        if let Some(w) = self.world.upgrade() {
            let mut a = w.accounts();
            if let Some(acc) = a.get_mut(&self.gpu) {
                acc.bar1_used = acc.bar1_used.saturating_sub(self.bytes);
            }
        }
    }
}

/// The refusal of a BAR1 charge: the aperture has not that much free.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("GPU `{gpu}`: {asked} bytes of BAR1 asked, {free} free")]
#[non_exhaustive]
pub struct Bar1Error {
    /// The GPU's UUID.
    pub gpu: String,
    /// What was asked.
    pub asked: u64,
    /// What is free.
    pub free: u64,
}

impl Memories {
    pub(crate) fn accounts(&self) -> MutexGuard<'_, BTreeMap<String, Account>> {
        self.accounts.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The GPU of the inventory with this UUID.
    pub(crate) fn gpu(&self, uuid: &str) -> Option<&Gpu> {
        self.gpus.iter().find(|g| g.uuid == uuid)
    }
    /// The GPU of the inventory with this UUID; a fake or test naming another is a bug in it.
    #[track_caller]
    fn known(&self, uuid: &str) -> &Gpu {
        self.gpu(uuid).unwrap_or_else(|| panic!("no GPU `{uuid}` in the world's inventory"))
    }

    /// The BAR1 bytes `gpu` has free, or `None` for no such GPU.
    pub(crate) fn bar1_free(&self, gpu: &str) -> Option<u64> {
        let size = self.gpu(gpu)?.bar1;
        let used = self.accounts().get(gpu).map_or(0, |a| a.bar1_used);
        Some(size.saturating_sub(used))
    }

    /// Charges `bytes` against `gpu`'s BAR1.
    #[track_caller]
    pub(crate) fn charge_bar1(self: &Arc<Self>, gpu: &str, bytes: u64) -> Result<Bar1Charge, Bar1Error> {
        let size = self.known(gpu).bar1;
        let mut accounts = self.accounts();
        let acc = accounts.entry(String::from(gpu)).or_default();
        let free = size.saturating_sub(acc.bar1_used);
        if bytes > free {
            return Err(Bar1Error {
                gpu: String::from(gpu),
                asked: bytes,
                free,
            });
        }
        acc.bar1_used += bytes;
        Ok(Bar1Charge {
            world: Arc::downgrade(self),
            gpu: String::from(gpu),
            bytes,
        })
    }

    /// `gpu` faults now: its calls answer success for `silent` more, then it is lost.
    #[track_caller]
    pub(crate) fn fault(&self, gpu: &str, silent: Duration) {
        self.known(gpu);
        let until = self.clock.now_unobserved().checked_add(silent).unwrap_or(Timestamp::from_nanos(u64::MAX));
        let mut accounts = self.accounts();
        let acc = accounts.entry(String::from(gpu)).or_default();
        if acc.fault.is_none() {
            acc.fault = Some(until);
            drop(accounts);
            self.journal.record_text("device", "fault", format!("{gpu} silent until {}", until.as_nanos()));
        }
    }

    /// `gpu`'s health at the world's time now.
    #[track_caller]
    pub(crate) fn health(&self, gpu: &str) -> Health {
        self.known(gpu);
        match self.accounts().get(gpu).and_then(|a| a.fault) {
            None => Health::Healthy,
            Some(until) if self.clock.now_unobserved() < until => {
                // Whoever asks until the answer changes waits for an instant.
                run::with_core(Core::told_time);
                Health::Silent { until }
            }
            Some(_) => Health::Lost,
        }
    }
}
