//! `RealClockWorld`: a scheduled test world over a real library, on the machine's clock.

use core::{any::Any, ops::Deref, panic::Location};
use std::{boxed::Box, net::SocketAddr};

use worldports::{CallEnd, KernelTooOld, Port, Table, Timestamp, TypedCall, Verdict, World, WorldCell};
use worldports_host::LibcRandom;

use super::{RunnerWorld, SimWorld, WorldDecl};
use crate::{
    RealClock, SimClock, SimEndpoint, SimEnv, SimFs, SimKernel, SimLoader, SimNet, SimOs, SimProcesses, SimShm, SimSignals, SimStore, SimThreads, TestId,
    scheduled::{CALL_LIMIT, Sweep, sweep_runs},
};

/// A scheduled test world whose libraries may be real: the seed still chooses who runs next,
/// and time is the machine's.
///
/// ```text
///                        SimWorld, scheduled            RealClockWorld
///   libraries            simulated                      real ones too, one thread inside at a time
///   who runs next        the seed                       the seed
///   time                 jumps when every thread waits  the machine's: a sleep takes as long as it says
///   same seed, same run  yes                            often, and not promised
/// ```
///
/// Its parts are [`SimWorld`]'s, which it derefs to. A test makes one through a scenario
/// (`Scenario::on_clock::<RealClock>()`), or with [`each_seed`](Self::each_seed), which shows
/// whether a test that passes on simulated time depends on time jumping:
///
/// ```
/// use core::time::Duration;
/// use cleantest_sim::RealClockWorld;
/// use worldports::{Clock, Threads, Timestamp, World};
///
/// RealClockWorld::each_seed(3, |w| {
///     let theirs = w.clone();
///     let mut quote = w.threads().spawn("quote", move || theirs.clock().sleep_by(theirs.clock().now() + Duration::from_millis(1))).expect("a thread");
///     assert!(w.threads().join_by(&mut quote, Timestamp::MAX).expect("joined").is_some());
/// });
/// ```
#[derive(Clone, Debug)]
pub struct RealClockWorld(SimWorld);

impl RealClockWorld {
    /// Runs `steps` once for each of `seeds` seeds, each run scheduled in a fresh world on the
    /// machine's clock.
    ///
    /// # Panics
    ///
    /// When a run does not finish; when `seeds` is 0.
    #[track_caller]
    pub fn each_seed(seeds: u64, steps: fn(Self)) {
        let at = Location::caller();
        let mut sweep = Sweep::seeds(seeds);
        sweep.call_limit = Some(CALL_LIMIT);
        sweep_runs(&sweep, steps as usize, || {
            let owner = SimWorld::build(WorldDecl::default(), SimClock::machine(), TestId::made_at(at)).unwrap_or_else(|e| panic!("RealClockWorld::each_seed: {e}"));
            let inside = owner.clone();
            let body: Box<dyn FnOnce() + Send> = Box::new(move || {
                inside.attach_scheduled();
                steps(Self(inside));
            });
            (owner, body)
        });
    }
    /// The world over `world`'s parts, when its clock is the machine's.
    #[doc(hidden)]
    #[must_use]
    pub fn of(world: SimWorld) -> Option<Self> {
        world.sim_clock().is_machine().then_some(Self(world))
    }
}

impl SimWorld {
    /// The first real library this world's loader serves.
    #[doc(hidden)]
    #[must_use]
    pub fn real_library(&self) -> Option<&str> {
        self.inner.process.libraries.real()
    }
}

impl Deref for RealClockWorld {
    type Target = SimWorld;
    fn deref(&self) -> &SimWorld {
        &self.0
    }
}

impl World for RealClockWorld {
    type Clock = RealClock;
    type Fs = SimFs;
    type Env = SimEnv;
    type Os = SimOs;
    type Net = SimNet;
    type Processes = SimProcesses;
    type Signals = SimSignals;
    type Shm = SimShm;
    type Loader = SimLoader;
    type Random = LibcRandom<SimKernel>;
    type Threads = SimThreads;
    type Endpoint<P: Port> = SimEndpoint<P>;
    type Store<T: Table> = SimStore<T>;
    fn clock(&self) -> RealClock {
        RealClock::of(self.0.clock())
    }
    fn fs(&self) -> &SimFs {
        self.0.fs()
    }
    fn env(&self) -> &SimEnv {
        self.0.env()
    }
    fn os(&self) -> &SimOs {
        self.0.os()
    }
    fn net(&self) -> &SimNet {
        self.0.net()
    }
    fn processes(&self) -> &SimProcesses {
        self.0.processes()
    }
    fn signals(&self) -> &SimSignals {
        self.0.signals()
    }
    fn random(&self) -> &LibcRandom<SimKernel> {
        self.0.random()
    }
    fn threads(&self) -> &SimThreads {
        self.0.threads()
    }
    fn shm(&self) -> &SimShm {
        self.0.shm()
    }
    fn loader(&self) -> &SimLoader {
        self.0.loader()
    }
    fn check_kernel(&self) -> Result<(), KernelTooOld> {
        self.0.check_kernel()
    }
    fn endpoint<P: Port>(&self, port: P, addr: SocketAddr) -> SimEndpoint<P> {
        self.0.endpoint(port, addr)
    }
    fn store<T: Table>(&self, table: T, url: &str) -> SimStore<T> {
        self.0.store(table, url)
    }
    fn cached<T: Send + Sync + 'static>(&self, cell: &'static WorldCell<T>, init: impl FnOnce() -> T) -> Option<&'static T> {
        self.0.cached(cell, init)
    }
    fn cached_by<T: Send + Sync + 'static>(&self, cell: &'static WorldCell<T>, deadline: Timestamp, init: impl FnOnce() -> T) -> Option<&'static T> {
        self.0.cached_by(cell, deadline, init)
    }
    fn install<T: Send + Sync + 'static>(&self, cell: &'static WorldCell<T>, value: T) -> &'static T {
        self.0.install(cell, value)
    }
    #[track_caller]
    fn enter_call(&self, call: &TypedCall<'_>) -> Verdict {
        self.0.enter_call(call)
    }
    #[track_caller]
    fn leave_call(&self, call: &TypedCall<'_>, end: CallEnd<'_>) {
        self.0.leave_call(call, end);
    }
    #[track_caller]
    fn enter_site(&self, site: &'static str, call: &'static str) {
        self.0.enter_site(site, call);
    }
    fn leave_site(&self) {
        self.0.leave_site();
    }
    #[track_caller]
    fn reach_point(&self, point: &'static str, payload: Option<&mut dyn Any>) {
        self.0.reach_point(point, payload);
    }
}
