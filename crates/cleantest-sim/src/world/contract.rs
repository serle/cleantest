//! `SimWorld` as worldports' `World`: its parts, its hooks and its cells.

use core::any::Any;
use std::{net::SocketAddr, string::String, vec::Vec};

use worldports::{CallEnd, KernelTooOld, Port, Table, Timestamp, TypedCall, Verdict, World, WorldCell};
use worldports_host::{LibcRandom, running_kernel};

use super::{SimWorld, both_kernels, kernel_checked};
use crate::{SimClock, SimEndpoint, SimEnv, SimFs, SimKernel, SimLoader, SimNet, SimOs, SimProcesses, SimShm, SimSignals, SimStore, SimThreads, alloc_depth::WorldCall, provider, site};

impl SimWorld {
    /// Returns one line for each fault the world armed, in the declared order: its place, how
    /// often its point was reached and how often it fired
    /// (`world.faults.quote.cq_post: reached 2 time(s), fired 1`). A fault that never fired is
    /// seen here with the count of the calls that reached it.
    #[must_use]
    pub fn armed_faults(&self) -> Vec<String> {
        self.inner.process.machine.faults.reached()
    }
}

impl World for SimWorld {
    type Clock = SimClock;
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
    fn clock(&self) -> SimClock {
        self.guard("w.clock()");
        self.inner.process.machine.clock.clone()
    }
    fn fs(&self) -> &SimFs {
        let _world = WorldCall::enter();
        self.guard("w.fs()");
        kernel_checked("SimWorld");
        &self.inner.fs
    }
    fn env(&self) -> &SimEnv {
        self.guard("w.env()");
        &self.inner.env
    }
    fn os(&self) -> &SimOs {
        let _world = WorldCall::enter();
        self.guard("w.os()");
        kernel_checked("SimWorld");
        &self.inner.os
    }
    fn net(&self) -> &SimNet {
        let _world = WorldCall::enter();
        self.guard("w.net()");
        kernel_checked("SimWorld");
        &self.inner.net
    }
    fn processes(&self) -> &SimProcesses {
        let _world = WorldCall::enter();
        self.guard("w.processes()");
        kernel_checked("SimWorld");
        &self.inner.processes
    }
    fn signals(&self) -> &SimSignals {
        let _world = WorldCall::enter();
        self.guard("w.signals()");
        kernel_checked("SimWorld");
        &self.inner.signals
    }
    fn random(&self) -> &LibcRandom<SimKernel> {
        let _world = WorldCall::enter();
        self.guard("w.random()");
        kernel_checked("SimWorld");
        &self.inner.random
    }
    fn threads(&self) -> &SimThreads {
        let _world = WorldCall::enter();
        self.guard("w.threads()");
        kernel_checked("SimWorld");
        &self.inner.threads
    }
    fn shm(&self) -> &SimShm {
        let _world = WorldCall::enter();
        self.guard("w.shm()");
        kernel_checked("SimWorld");
        &self.inner.shm
    }
    fn loader(&self) -> &SimLoader {
        let _world = WorldCall::enter();
        self.guard("w.loader()");
        kernel_checked("SimWorld");
        &self.inner.loader
    }
    fn check_kernel(&self) -> Result<(), KernelTooOld> {
        self.guard("w.check_kernel()");
        both_kernels(&running_kernel().map(drop), &self.inner.process.machine.host.lock().uname().release)
    }
    fn endpoint<P: Port>(&self, _port: P, addr: SocketAddr) -> SimEndpoint<P> {
        self.guard("w.endpoint()");
        SimEndpoint::new(self.inner.process.journal.clone(), addr)
    }
    fn store<T: Table>(&self, _table: T, url: &str) -> SimStore<T> {
        self.guard("w.store()");
        SimStore::new(self.inner.process.journal.clone(), url)
    }
    fn cached<T: Send + Sync + 'static>(&self, cell: &'static WorldCell<T>, init: impl FnOnce() -> T) -> Option<&'static T> {
        self.guard("w.cached()");
        self.cells().cached(self, cell, init)
    }
    fn cached_by<T: Send + Sync + 'static>(&self, cell: &'static WorldCell<T>, deadline: Timestamp, init: impl FnOnce() -> T) -> Option<&'static T> {
        self.guard("w.cached_by()");
        self.cells().cached_by(self, cell, deadline, init)
    }
    fn install<T: Send + Sync + 'static>(&self, cell: &'static WorldCell<T>, value: T) -> &'static T {
        self.guard("w.install()");
        self.cells().install(self, cell, value)
    }
    #[track_caller]
    fn enter_call(&self, call: &TypedCall<'_>) -> Verdict {
        provider::enter(&self.inner, call)
    }
    #[track_caller]
    fn leave_call(&self, call: &TypedCall<'_>, end: CallEnd<'_>) {
        provider::leave(&self.inner, call, end);
    }
    #[track_caller]
    fn enter_site(&self, site: &'static str, call: &'static str) {
        site::enter(&self.inner.process.journal, site, call);
    }
    fn leave_site(&self) {
        site::leave();
    }
    #[track_caller]
    fn reach_point(&self, point: &'static str, payload: Option<&mut dyn Any>) {
        self.inner.process.reach(point, payload);
    }
}
