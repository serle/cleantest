//! `ProbeWorld`: a world with no value, which `#[sut]`'s every-build checks put in a world SUT's
//! type (`Desk<ProbeWorld>`) to ask the types of its verbs, so the production face needs no
//! world implementation of its own. No value of it exists: every method is `match *self {}`. Its
//! parts are worldports' stand-ins; the clock, the endpoint and the store, which have none, are
//! this type itself.

use core::{
    any::Any,
    future::{Future, pending},
};
use std::{net::SocketAddr, vec::Vec};

use worldports::{
    CallEnd, CallError, Clock, Endpoint, NoEnv, NoFs, NoLoader, NoNet, NoOs, NoProcesses, NoRandom, NoShm, NoSignals, NoThreads, Port, Scheduled, Store, StoreError, Table, Timestamp, TypedCall,
    Verdict, World, WorldCell,
};

/// A world no value of which exists: the type `#[sut]`'s every-build checks name a world SUT
/// at. Its clock, endpoint and store are this type too.
#[derive(Clone, Copy, Debug)]
pub enum ProbeWorld {}

impl Clock for ProbeWorld {
    fn now(&self) -> Timestamp {
        match *self {}
    }
    fn sleep_by(&self, _deadline: Timestamp) {
        match *self {}
    }
    fn sleep_by_async(&self, _deadline: Timestamp) -> impl Future<Output = ()> + Send + use<> {
        pending()
    }
}
impl Scheduled<NoThreads> for ProbeWorld {}
impl<P: Port> Endpoint<P> for ProbeWorld {
    fn call(&self, _req: P::Req) -> impl Future<Output = Result<P::Resp, CallError>> + Send {
        pending()
    }
}
impl<T: Table> Store<T> for ProbeWorld {
    fn get(&self, _key: &T::Key) -> impl Future<Output = Result<Option<T::Row>, StoreError>> + Send {
        pending()
    }
    fn put(&self, _key: T::Key, _row: T::Row) -> impl Future<Output = Result<(), StoreError>> + Send {
        pending()
    }
    fn delete(&self, _key: &T::Key) -> impl Future<Output = Result<(), StoreError>> + Send {
        pending()
    }
    fn scan(&self, _from: &T::Key, _to: &T::Key) -> impl Future<Output = Result<Vec<(T::Key, T::Row)>, StoreError>> + Send {
        pending()
    }
}
impl World for ProbeWorld {
    type Clock = Self;
    type Fs = NoFs;
    type Env = NoEnv;
    type Os = NoOs;
    type Net = NoNet;
    type Processes = NoProcesses;
    type Signals = NoSignals;
    type Shm = NoShm;
    type Loader = NoLoader;
    type Random = NoRandom;
    type Threads = NoThreads;
    type Endpoint<P: Port> = Self;
    type Store<T: Table> = Self;
    fn clock(&self) -> Self {
        *self
    }
    fn fs(&self) -> &NoFs {
        match *self {}
    }
    fn env(&self) -> &NoEnv {
        match *self {}
    }
    fn os(&self) -> &NoOs {
        match *self {}
    }
    fn net(&self) -> &NoNet {
        match *self {}
    }
    fn processes(&self) -> &NoProcesses {
        match *self {}
    }
    fn signals(&self) -> &NoSignals {
        match *self {}
    }
    fn shm(&self) -> &NoShm {
        match *self {}
    }
    fn loader(&self) -> &NoLoader {
        match *self {}
    }
    fn random(&self) -> &NoRandom {
        match *self {}
    }
    fn threads(&self) -> &NoThreads {
        match *self {}
    }
    fn endpoint<P: Port>(&self, _port: P, _addr: SocketAddr) -> Self {
        *self
    }
    fn store<T: Table>(&self, _table: T, _url: &str) -> Self {
        *self
    }
    fn enter_call(&self, _call: &TypedCall<'_>) -> Verdict {
        match *self {}
    }
    fn leave_call(&self, _call: &TypedCall<'_>, _end: CallEnd<'_>) {
        match *self {}
    }
    fn enter_site(&self, _site: &'static str, _call: &'static str) {
        match *self {}
    }
    fn leave_site(&self) {
        match *self {}
    }
    fn reach_point(&self, _point: &'static str, _payload: Option<&mut dyn Any>) {
        match *self {}
    }
    fn cached<T: Send + Sync + 'static>(&self, _cell: &'static WorldCell<T>, _init: impl FnOnce() -> T) -> Option<&'static T> {
        match *self {}
    }
    fn cached_by<T: Send + Sync + 'static>(&self, _cell: &'static WorldCell<T>, _deadline: Timestamp, _init: impl FnOnce() -> T) -> Option<&'static T> {
        match *self {}
    }
    fn install<T: Send + Sync + 'static>(&self, _cell: &'static WorldCell<T>, _value: T) -> &'static T {
        match *self {}
    }
}
