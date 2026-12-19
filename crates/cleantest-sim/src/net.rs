//! `SimEndpoint` and `SimStore`: a port or a table, which no world simulates, so every call on it
//! is declined.

use core::{fmt, marker::PhantomData, panic::Location};
use std::{borrow::ToOwned, format, net::SocketAddr, string::ToString, vec::Vec};

use worldports::{CallError, Endpoint, Port, Store, StoreError, Table};

use super::Journal;
use super::os::declined_panic;

/// The world's client for port `P`.
///
/// No world simulates an endpoint, so a call is declined:
/// recorded in the world when made, under the port's name, and its future panics, naming the port.
pub struct SimEndpoint<P> {
    journal: Journal,
    _p: PhantomData<fn() -> P>,
}
impl<P: Port> fmt::Debug for SimEndpoint<P> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimEndpoint").field("port", &P::NAME).finish_non_exhaustive()
    }
}

impl<P: Port> SimEndpoint<P> {
    pub(crate) fn new(journal: Journal, addr: SocketAddr) -> Self {
        journal.record_text(P::NAME, "connect", addr.to_string());
        Self { journal, _p: PhantomData }
    }
}

impl<P: Port> Endpoint<P> for SimEndpoint<P> {
    #[track_caller]
    fn call(&self, req: P::Req) -> impl Future<Output = Result<P::Resp, CallError>> + Send {
        let detail = format!("{req:?}");
        let name = P::NAME;
        let msg = self.journal.decline(
            name,
            format!("call {detail}"),
            format!("cleantest simulates no endpoint, so a call to `{name}` has no answer: give the SUT a client that the test writes"),
            Location::caller(),
        );
        async move {
            declined_panic(msg);
            Err(CallError::Unavailable("declined by the test's world".to_owned()))
        }
    }
}

/// The world's client for table `T`.
///
/// No world simulates a store, so a call is declined:
/// recorded in the world when made, under the table's name, and its future panics, naming the
/// table.
pub struct SimStore<T> {
    journal: Journal,
    _t: PhantomData<fn() -> T>,
}
impl<T: Table> fmt::Debug for SimStore<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SimStore").field("table", &T::NAME).finish_non_exhaustive()
    }
}

impl<T: Table> SimStore<T> {
    pub(crate) fn new(journal: Journal, url: &str) -> Self {
        journal.record_text(T::NAME, "connect", url.to_owned());
        Self { journal, _t: PhantomData }
    }
    #[track_caller]
    fn undeclared<R>(&self, op: &str) -> impl Future<Output = Result<R, StoreError>> + Send + use<T, R> {
        let name = T::NAME;
        let msg = self.journal.decline(
            name,
            op.to_owned(),
            format!("cleantest simulates no store, so a call to `{name}` has no answer: give the SUT a client that the test writes"),
            Location::caller(),
        );
        async move {
            declined_panic(msg);
            Err(StoreError::Unavailable("declined by the test's world".to_owned()))
        }
    }
}

impl<T: Table> Store<T> for SimStore<T> {
    #[track_caller]
    fn get(&self, _key: &T::Key) -> impl Future<Output = Result<Option<T::Row>, StoreError>> + Send {
        self.undeclared("get")
    }
    #[track_caller]
    fn put(&self, _key: T::Key, _row: T::Row) -> impl Future<Output = Result<(), StoreError>> + Send {
        self.undeclared("put")
    }
    #[track_caller]
    fn delete(&self, _key: &T::Key) -> impl Future<Output = Result<(), StoreError>> + Send {
        self.undeclared("delete")
    }
    #[track_caller]
    fn scan(&self, _from: &T::Key, _to: &T::Key) -> impl Future<Output = Result<Vec<(T::Key, T::Row)>, StoreError>> + Send {
        self.undeclared("scan")
    }
}
