//! A machine that loses its power, one that is shut down, and its boot.
//!
//! ```text
//!   power_off   ports dark ─▶ programs killed ─▶ memory empty ─▶ disks as they were made durable
//!   shut_down   programs killed ─▶ what they sent last is out ─▶ ports dark ─▶ memory empty ─▶ disks written
//!   boot        clock from 0 ─▶ cards plugged in ─▶ ports lit
//! ```
//!
//! The ports go dark before a program is killed, since the end of a process closes its sockets and a
//! dead machine says goodbye to nobody. The programs end before the disks are restored, so that none
//! of them writes into a file that was. The machine itself stays the same value throughout: the
//! run, the links and the test hold it, and its name, disks, record and declared faults outlive it.

use core::mem;
use std::sync::PoisonError;

use super::{SimCluster, now};
use crate::{
    SimWorld, WorldError,
    sched::{
        core::Point,
        place::MachineId,
        run::{self, with_core},
    },
    world::home,
};

/// How a machine loses its power.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PowerOff {
    /// The cards at the far ends of its cables lose their carrier. By default they see nothing,
    /// which is the harder thing to live with. A switch tells nobody either way.
    pub carrier_lost: bool,
}

impl SimCluster {
    /// Cuts `machine`'s power, at this instant: its programs are gone with no destructor run, its
    /// memory with them, its files are what was made durable, and no peer is told.
    ///
    /// # Panics
    ///
    /// On a thread of a program, or of no run; when there is no such machine, or it is down
    /// already; while the calling thread holds a file, a mapping or a socket of the machine, each of
    /// which it names.
    #[track_caller]
    pub fn power_off(&self, machine: &str, how: PowerOff) {
        let (at, world) = self.to_stop(machine, "power_off");
        self.fabric.dark(at, now(), how.carrier_lost);
        world.end_processes();
        self.goes_down(at, "power_off", false);
    }

    /// Shuts `machine` down: its programs are killed, which closes their sockets; what that and they
    /// sent leaves its ports, which takes time; its files are written back; and it is off. Nobody
    /// waits for an answer.
    ///
    /// # Panics
    ///
    /// As [`power_off`](Self::power_off).
    #[track_caller]
    pub fn shut_down(&self, machine: &str) {
        let (at, world) = self.to_stop(machine, "shut_down");
        world.end_processes();
        let clock = &world.process().machine.clock;
        if let Some(out) = self.fabric.out_at(at).filter(|out| *out > now()) {
            let out = clock.run_time(clock.passed(out));
            run::block_until(out, "cluster.shut_down", &|| false);
        }
        self.fabric.dark(at, now(), false);
        self.goes_down(at, "shut_down", true);
    }

    /// Boots `machine`, which is down: its clock counts from 0, its cards are plugged in as they were
    /// declared, its disks hold what they held, and all that is drawn on it is drawn anew. Its
    /// programs are the caller's to start again.
    ///
    /// # Panics
    ///
    /// On a thread of a program, or of no run; when there is no such machine, or it is not down; and
    /// for what [`try_boot`](Self::try_boot) refuses.
    #[track_caller]
    pub fn boot(&self, machine: &str) {
        if let Err(e) = self.try_boot(machine) {
            panic!("{e}");
        }
    }

    /// As [`boot`](Self::boot), and returns what it refuses.
    ///
    /// # Errors
    ///
    /// The refusal of a card's engine, which had taken the same declaration before. The machine stays
    /// as down as it was, and may be booted again.
    ///
    /// # Panics
    ///
    /// On a thread of a program, or of no run; when there is no such machine, or it is not down.
    #[track_caller]
    pub fn try_boot(&self, machine: &str) -> Result<(), WorldError> {
        let (at, world) = self.told_to(machine, "boot");
        let process = world.process();
        let its = &process.machine;
        assert!(its.clock.off_since().is_some(), "`boot` of `{machine}`, which is not down");
        let stood = its.clock.boot(now());
        if let Err(error) = its.cards.boot(its.seed()) {
            its.cards.power_off();
            its.clock.stays_off(stood);
            return Err(WorldError::Machine {
                machine: machine.into(),
                error: error.into(),
            });
        }
        process.draws_under(its.seed());
        self.fabric.light(at);
        process.journal.record_text("machine", "boot", world.machine().boot_id());
        with_core(|core, me| core.changed(Some(me), true));
        Ok(())
    }

    /// The place and the world of `machine`, for `call` made by the thread that drives the run.
    #[track_caller]
    fn told_to(&self, machine: &str, call: &str) -> (usize, &SimWorld) {
        let world = self.machine(machine).world();
        assert!(
            home::number() == 0,
            "`{call}` of `{machine}` on a thread of a program, which would end half way through: only the thread that drives the machines, at home on none, cuts their power"
        );
        assert!(run::scheduled(), "`{call}` of `{machine}` on a thread of no run");
        run::point(Point::Plain, call);
        (self.place(machine), world)
    }

    #[track_caller]
    fn to_stop(&self, machine: &str, call: &'static str) -> (usize, &SimWorld) {
        let (at, world) = self.told_to(machine, call);
        assert!(world.process().machine.clock.off_since().is_none(), "`{call}` of `{machine}`, which is down already");
        // It panics, and leaves the machine as it is.
        world.refuses_to_stop(call);
        (at, world)
    }

    /// The machine at `at`, whose ports are dark and whose programs are dead, is off: what lived
    /// in its memory is emptied in place, and its next life begins at its boot.
    #[track_caller]
    fn goes_down(&self, at: usize, call: &'static str, clean: bool) {
        let world = &self.worlds[at];
        let its = &world.process().machine;
        its.begins_anew();
        let seed = its.seed();
        its.cards.power_off();
        its.network.power_off(seed);
        its.memories.power_off(seed);
        its.ring_model.power_off();
        for process in its.all() {
            process.power_off();
        }
        // Whoever holds one finds that it has ended, and has no life of its PID left to close.
        let programs = mem::take(&mut *self.programs[at].lock().unwrap_or_else(PoisonError::into_inner));
        programs.iter().for_each(|program| program.reap());
        its.pids_forget();
        its.objects.clear();
        world.starts_over(call, clean);
        its.clock.power_off(now());
        home::is_wary_now();
        with_core(|core, me| {
            // Nobody is left there to stand still, and whoever its next life starts is to run.
            core.go_on(MachineId::at(at));
            core.changed(Some(me), true);
        });
    }
}
