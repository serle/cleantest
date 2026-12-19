//! `w.child(name)`: a child about to be started, what it is armed with and what it is handed.

use std::{
    borrow::ToOwned,
    boxed::Box,
    io,
    os::fd::{OwnedFd, RawFd},
    string::String,
    vec::Vec,
};

use worldports::{AsDescriptor, Call, Site};

use super::{Blocks, Child, Verb, resident::Resident, wire::encode};
use crate::{
    SimOs, SimWorld,
    points::{KillAt, point_index},
    sched::run,
};
use cleantest_process::kernel as raw;

/// A point a child is armed at: a library's site (`desk::sites::IN_LOCK`) or a part entry
/// (`"fs.sync_all"`).
pub trait IntoPoint {
    /// Returns the point's name.
    fn into_point(self) -> String;
}
impl<C: Call> IntoPoint for Site<C> {
    fn into_point(self) -> String {
        self.name().to_owned()
    }
}
impl IntoPoint for &str {
    fn into_point(self) -> String {
        self.to_owned()
    }
}

/// A child about to be spawned: `w.child("creator").park_at(sites::AFTER_PUBLISH).spawn(create)`.
#[must_use = "a child starts only when `spawn` or `run` is called"]
pub struct ChildBuilder<'w> {
    pub(super) world: &'w SimWorld,
    pub(super) name: String,
    pub(super) arm: Option<(String, u16)>,
    pub(super) kill_at: Option<KillAt>,
    pub(super) kill_anywhere: bool,
    /// Copies of the descriptors handed to the child, each with its number there.
    pub(super) inherit: Vec<(OwnedFd, RawFd)>,
}

impl SimWorld {
    /// Returns a child named `name` to arm and spawn: a second process running one of the
    /// test's `#[verb]` functions in this world.
    ///
    /// In a free-running test it is a real process. In a seeded run it is a process inside the
    /// run: a world of its own on the same machine, with its own PID, descriptors, mappings and
    /// limits, whose threads the seed orders with every other thread's. One test body serves
    /// both. The program's own `static`s are the one thing such processes share and real ones
    /// do not: keep a process's state in `w.cached`.
    ///
    /// ```ignore
    /// let creator = w.child("creator").park_at(desk::sites::AFTER_PUBLISH).spawn(create);
    /// creator.kill();
    /// ```
    ///
    /// # Panics
    ///
    /// In a child `fork_with` forked, on the parent's world.
    #[track_caller]
    pub fn child(&self, name: &str) -> ChildBuilder<'_> {
        self.process().journal.guard().check("w.child()");
        ChildBuilder {
            world: self,
            name: name.to_owned(),
            arm: None,
            kill_at: None,
            kill_anywhere: false,
            inherit: Vec::new(),
        }
    }
    /// The blocks every participant maps, made at the first call in the test process (with the
    /// crash model's lock table, so no child ever makes either); refused in a child.
    pub(crate) fn blocks(&self) -> io::Result<&Blocks> {
        let process = self.process();
        if let Some(b) = process.machine.blocks.get() {
            return Ok(b);
        }
        if self.child_side().is_some() {
            // A child's own blocks are its side's, joined; making a second set would replace the
            // world's clock block under every participant.
            return Err(io::Error::other("a child's world starts no children: only the test process spawns and forks"));
        }
        let dir = process.machine.run()?.to_path_buf();
        self.fs_sim().crash_ready()?;
        let b = Blocks::create(&dir, process.machine.clock.now_unobserved().as_nanos())?;
        let b = process.machine.blocks.get_or_init(|| b);
        process.machine.pids_made();
        for size in [2 << 20, 1 << 30] {
            if let Some(c) = process.machine.host.lock().pool(size) {
                b.publish_pool(size, c.into());
            }
        }
        Ok(b)
    }
}

impl ChildBuilder<'_> {
    /// Arms the child to park at its first arrival at `point`; the spawn returns once it is
    /// parked there.
    pub fn park_at(self, point: impl IntoPoint) -> Self {
        self.park_at_nth(point, 1)
    }
    /// Arms the child to park at its `n`th arrival at `point` (from 1).
    pub fn park_at_nth(mut self, point: impl IntoPoint, n: u16) -> Self {
        self.arm = Some((point.into_point(), n));
        self
    }
    /// Arms the child to be killed, as by `SIGKILL`, at its `nth` arrival at `point` (from 1),
    /// before the call or the point it arrives at has any effect. A child that ends before it
    /// comes there is not killed.
    ///
    /// ```ignore
    /// let writer = w.child("writer").kill_at(board::sites::CLAIMED, 3).spawn(publish);
    /// expect(&writer.wait()).is("signalled: SIGKILL");
    /// ```
    pub fn kill_at(mut self, point: impl IntoPoint, nth: u64) -> Self {
        self.kill_at = Some(KillAt {
            point: point.into_point(),
            nth,
            expect: None,
        });
        self
    }
    /// Arms the child to be killed, as by `SIGKILL`, at one of its scheduling points, which the
    /// run's seed draws: over the seeds of a sweep it dies at each of its first points, the
    /// earlier ones more often (the `n`th, up to 1,023, in about one seed of `10 n`). A child
    /// that ends before the point drawn is not killed, so a test takes both outcomes.
    ///
    /// Only a seeded run can kill it so: [`spawn`](Self::spawn) refuses it elsewhere.
    pub fn kill_anywhere(mut self) -> Self {
        self.kill_anywhere = true;
        self
    }
    /// Hands the child a copy of `fd` at descriptor `number`, as a shell's `3<file` does: the
    /// verb takes it with `w.os().adopt_fd_number(number)`.
    ///
    /// ```ignore
    /// let reader = w.child("reader").inherit(&ring, 3).spawn(read_ring);
    /// ```
    ///
    /// # Panics
    ///
    /// For a `number` below 3, the child's standard streams; for one handed already; when `fd`
    /// cannot be duplicated.
    #[track_caller]
    pub fn inherit(mut self, fd: &(impl AsDescriptor<SimOs> + ?Sized), number: RawFd) -> Self {
        let name = &self.name;
        assert!(number >= 3, "child `{name}`: descriptor {number} is one of its standard streams: hand it a number from 3 up");
        assert!(self.inherit.iter().all(|(_, n)| *n != number), "child `{name}`: descriptor {number} is handed to it twice");
        let copy = fd.as_descriptor().fd().and_then(raw::dup_cloexec);
        let copy = copy.unwrap_or_else(|e| panic!("child `{name}`: the descriptor for its number {number}: {e}"));
        self.inherit.push((copy, number));
        self
    }
    /// Arms the crash sweep's kill: the child dies at its main thread's `nth` arrival at
    /// `point`, if its arrivals so far are `expect`.
    pub(crate) fn kill_at_recorded(mut self, point: &str, nth: u64, expect: Vec<String>) -> Self {
        self.kill_at = Some(KillAt {
            point: point.to_owned(),
            nth,
            expect: Some(expect),
        });
        self
    }
    /// Starts the child running `verb` in this world, and returns its handle: once parked, when
    /// it was armed with `park_at`.
    ///
    /// # Panics
    ///
    /// When the world cannot start a child (its blocks, its descriptor, its `exec`), when every
    /// slot is taken, when a child of that name exists, when the armed point is unknown, or when
    /// an armed child ends before it parks; for `kill_anywhere` outside a seeded run; and, for a
    /// real process, naming the limit, when the world declares a machine past its huge-page
    /// pools, which a child's world does not see, or when ended children whose handles are still
    /// held take the slots.
    #[track_caller]
    pub fn spawn<V: Verb>(mut self, verb: V) -> Child {
        let _ = verb;
        let name = self.name.clone();
        let armed = self.arm.iter().map(|(p, _)| p).chain(self.kill_at.iter().map(|k| &k.point));
        for point in armed {
            assert!(point_index(point).is_some(), "child `{name}`: `{point}` is no catalogue entry and no site of the linked tables");
        }
        let point = self.arm.as_ref().map(|(point, _)| point.clone());
        let started = if run::simulated() {
            Resident::start(self, V::ENTRY, Box::new(|w| encode(&V::run(w)))).map(Child::from)
        } else {
            assert!(
                !self.kill_anywhere,
                "child `{name}`: `kill_anywhere()` outside a seeded run: no seed draws its point. Arm it with `kill_at(point, nth)`, or run the test with seeds"
            );
            self.start(V::ENTRY, None).map(Child::from)
        };
        let c = started.unwrap_or_else(|e| panic!("child `{name}`: {e}"));
        if let Some(point) = point {
            c.until_parked(&point);
        }
        c
    }
}
