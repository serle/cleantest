//! The ring's wait: `ring_enter_by` submits, then waits on the world's clock until enough of the
//! program's completions are due. In a scheduled run the wait is the scheduler's, until the
//! earliest instant something is due or a waiting operation's descriptor turns ready; outside
//! one it is `poll_by`'s recheck loop.

use core::{cell::RefCell, time::Duration};
use std::{format, io, thread};

use worldports::Timestamp;

use super::core::RingCore;
use crate::{
    os::{SimOs, children::wait_refusal, wait_table::Waited},
    sched::run,
};
use cleantest_process::kernel as raw;

/// How often a wait outside a scheduled run looks again.
const RECHECK: Duration = Duration::from_millis(1);

impl SimOs {
    /// `ring_enter_by`: `Ok(Some(submitted))` once `wait_for` of the program's completions are
    /// due, `Ok(None)` at `deadline`.
    #[track_caller]
    pub(crate) fn ring_wait(&self, ring: &mut RingCore, wait_for: u32, deadline: Timestamp) -> io::Result<Option<u32>> {
        ring.live()?;
        let submitted = ring.submit()?;
        let mut waited = Waited::default();
        loop {
            let ready = ring.ready();
            if ready >= wait_for as usize {
                ring.journal("ring_enter_by", || format!("{ready} ready"));
                return Ok(Some(submitted));
            }
            if ring.now() >= deadline {
                ring.journal("ring_enter_by", || format!("{ready} ready, TimedOut"));
                return Ok(None);
            }
            let mut fds = ring.waiting();
            if run::scheduled() {
                let until = ring.next_instant().map_or(deadline, |t| t.min(deadline));
                let fds = RefCell::new(fds);
                let kernel = self.kernel();
                run::block_until(self.process.machine.clock.run_time(until), "os.ring_enter_by", &|| {
                    let mut fds = fds.borrow_mut();
                    ring.futex_is_woken() || !fds.is_empty() && kernel.ready_now(&mut fds) > 0
                });
                continue;
            }
            if fds.is_empty() && !ring.waits_on_a_futex() && self.never_passes(deadline) {
                panic!(
                    "{}",
                    wait_refusal("os.ring_enter_by", "the ring waits on no descriptor or word, so only this clock's advance could complete it")
                );
            }
            waited.again(&self.process, "os.ring_enter_by");
            if fds.is_empty() {
                thread::sleep(RECHECK);
            } else {
                let _ = raw::poll(&mut fds, Some(RECHECK));
            }
        }
    }
    /// `ring_close_by`: closes `ring`, waiting until its last operation has ended or `deadline`
    /// has come.
    #[track_caller]
    pub(crate) fn ring_close_wait(&self, ring: &mut RingCore, deadline: Timestamp) -> io::Result<()> {
        loop {
            match ring.close() {
                Err(e) if e.kind() == io::ErrorKind::ResourceBusy && ring.now() < deadline => {}
                answer => return answer,
            }
            let until = ring.next_instant().map_or(deadline, |t| t.min(deadline));
            if run::scheduled() {
                run::block_until(self.process.machine.clock.run_time(until), "os.ring_close_by", &|| false);
                continue;
            }
            if self.never_passes(until) {
                panic!(
                    "{}",
                    wait_refusal("os.ring_close_by", "the ring's last completion is due at an instant only this clock's advance reaches")
                );
            }
            thread::sleep(RECHECK);
        }
    }
}
