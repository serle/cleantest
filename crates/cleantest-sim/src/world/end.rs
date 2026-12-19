//! A world's end: what its process left behind, and, with the process that led the machine, what
//! the machine did; then the evidence kept or removed.

use core::sync::atomic::Ordering;
use std::{
    borrow::ToOwned,
    format,
    string::{String, ToString},
    thread, vec,
    vec::Vec,
};

use super::Inner;
use crate::{ANSWERED_LATER, hits, os::children::Record};

impl Inner {
    /// What the end of the world's process found wrong; nothing the second time.
    pub(crate) fn checks(&self) -> Vec<String> {
        if self.ended.swap(true, Ordering::AcqRel) {
            return vec![];
        }
        // First: a step that is running may still use what the rest of the end looks at.
        self.process.library.end_threads();
        let mut late = if self.process.leads { self.machine_checks() } else { Vec::new() };
        late.extend(self.process.participant.unacted());
        if self.process.leads {
            self.os.kernel().search_all();
        }
        for r in self.process.journal.live_regions() {
            late.push(format!(
                "region `{r}` is still mapped when its world ends (a leak): drop it before the test ends, or keep it on purpose with `region.leak()`"
            ));
        }
        for m in self.process.maps.leaks() {
            late.push(format!(
                "mapping {m} is still mapped when its world ends (a leak): drop it or `w.os().munmap` it before the test ends, or keep it on purpose with `map.leak()`"
            ));
        }
        if self.process.leads {
            self.record_checks(&mut late);
        }
        if !late.is_empty() {
            self.process.machine.failed.store(true, Ordering::Release);
        }
        late
    }
    /// The machine ends with the process that led it: its devices stop, then each says what was
    /// declared of it and never happened.
    fn machine_checks(&self) -> Vec<String> {
        let machine = &self.process.machine;
        let cards = machine.cards.end();
        machine.memories.end();
        let mut late = machine.faults.unfired();
        late.extend(cards);
        late.extend(machine.network.faults_unmet());
        late.extend(machine.network.links().unmet());
        late
    }
    /// What the machine's record holds that no test took, whichever process made it.
    fn record_checks(&self, late: &mut Vec<String>) {
        for r in self.process.journal.take_declined() {
            if r.is_answered_later() {
                late.push(format!("{r}; it {ANSWERED_LATER}"));
                continue;
            }
            late.push(format!(
                "{r}; nothing failed the test with it (a fallback, a spawned thread or task, a `catch_unwind` or a `Drop` caught its panic): a test that expects it takes it with `expect_declined:` in a scenario's YAML, `s.expect_declined()` in a scenario in code, or `w.take_declined()` on a world built in code"
            ));
        }
        for leak in self.process.journal.take_leaks() {
            late.push(format!("{leak}; a test that expects it takes it with `w.take_leaks()`"));
        }
    }
    /// The world's process, one of several on its machine, has ended, however it did: the machine
    /// takes back what it held, and its world is closed. Nothing it held is a leak.
    pub(crate) fn released(&self) {
        self.ended.store(true, Ordering::Release);
        self.os.kernel().release();
        self.finalise(false);
    }
    /// Closes the world, once: the machine too, when the world's process led it.
    pub(super) fn finalise(&self, keep: bool) {
        if self.finalised.swap(true, Ordering::AcqRel) || self.process.participant.child_side().is_some() {
            return;
        }
        let machine = &self.process.machine;
        let keep = machine.failed.fetch_or(keep, Ordering::AcqRel) || keep;
        if !self.process.leads {
            let own = self.process.state().getpid().as_raw().cast_unsigned();
            if self.process.participant.as_resident().is_none() {
                machine.pid_exit(own);
            }
            self.process.journal.close_process(machine.dirs.kept(), &self.test_id.to_string());
            return;
        }
        if let Some(b) = self.process.machine.blocks.get() {
            // No participant joins after this; every child still running is its handle's to end.
            b.clock.end();
        }
        self.fs.end_real(keep);
        hits::write(&self.process.journal, &self.test_id);
        let lines = if keep { self.process.journal.lines() } else { Vec::new() };
        self.process.journal.close(self.process.machine.dirs.kept(), &self.test_id.to_string());
        self.process.machine.dirs.end(keep, &lines);
        self.process.machine.objects.clear();
        self.os.kernel().no_longer_apart();
        self.process.machine.addresses.end();
    }
    /// The test ended: run the end checks, close the world, and fail the test with what the
    /// checks found (unless it is already failing: the evidence is kept, and a second panic
    /// would abort).
    pub(super) fn end(&self) {
        let late = self.checks();
        if let Some(side) = self.process.participant.child_side() {
            // A child's findings fail the test through its parent, which reads them from the ring.
            for m in &late {
                side.send(Record::EndCheck, m);
            }
            return;
        }
        if self.pending.load(Ordering::Acquire) == 0 {
            self.finalise(thread::panicking() || !late.is_empty());
        }
        assert!(
            late.is_empty() || thread::panicking(),
            "{}: {} found, at its end:\n  {}\nevidence: {}/",
            self.test_id,
            if self.process.leads {
                "the world".to_owned()
            } else {
                format!("the process `{}`", self.process.name)
            },
            late.join("\n  "),
            self.process.machine.dirs.kept_shown()
        );
    }
}
