//! A library call refused while the test runs: what a test arms when the call to refuse is the
//! next one, and not one a scenario could count to.

use core::num::NonZeroI32;
use std::{
    borrow::ToOwned,
    format,
    string::String,
    sync::{Mutex, MutexGuard, PoisonError},
    vec::Vec,
};

use super::linked::call_row;
use crate::SimWorld;

/// The refusals armed and not yet answered, in the order they were armed.
#[derive(Debug, Default)]
pub(crate) struct Refusals(Mutex<Vec<Refusal>>);

#[derive(Debug)]
struct Refusal {
    entry: &'static str,
    reason: &'static str,
    code: NonZeroI32,
}

impl Refusals {
    fn armed(&self) -> MutexGuard<'_, Vec<Refusal>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
    /// Takes the first refusal armed for `entry`: its reason and code.
    pub(crate) fn take(&self, entry: &str) -> Option<(&'static str, NonZeroI32)> {
        let mut armed = self.armed();
        let at = armed.iter().position(|r| r.entry == entry)?;
        let r = armed.remove(at);
        Some((r.reason, r.code))
    }
    /// One line for each refusal no call answered: a failure of the test at the world's end.
    pub(crate) fn unanswered(&self) -> Vec<String> {
        let line = |r: &Refusal| format!("w.refuse_next({:?}, {:?}): no call of it came after it was armed", r.entry, r.reason);
        self.armed().iter().map(line).collect()
    }
}

impl SimWorld {
    /// Refuses the next call of the library entry `entry` (`"toy.post"`), once, with the code it
    /// calls `reason` (`"ENOMEM"`): the fake's body does not run. The world's end fails the test
    /// with a refusal no call came for.
    ///
    /// It is for a test that knows the call only as the next one. `world.faults` arms the same
    /// refusal by its count, from the world's start.
    ///
    /// # Panics
    ///
    /// When no linked table of calls has `entry`, or `entry` does not list `reason` among its
    /// codes.
    #[track_caller]
    pub fn refuse_next(&self, entry: &str, reason: &str) {
        let Some((_, row)) = call_row(entry) else {
            panic!("refuse_next: `{entry}` is in no table of calls this test links");
        };
        let Some((reason, code)) = row.codes().iter().find(|(name, _)| *name == reason) else {
            let listed: Vec<String> = row.codes().iter().map(|(name, _)| (*name).to_owned()).collect();
            panic!("refuse_next: `{entry}` does not fail with `{reason}`; it lists {}", listed.join(", "));
        };
        self.inner_ref().process.machine.faults.next().armed().push(Refusal {
            entry: row.entry(),
            reason,
            code: *code,
        });
    }
}
