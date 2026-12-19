//! A call the world always declines, which a test may take: one to the quotes endpoint, since no
//! world simulates an endpoint. A host-model call (`os`, `/proc`, `/sys`, `/dev`) is answered by
//! the host model, so it is not one a test takes.

use std::net::SocketAddr;

use worldports::{CallError, Endpoint, LiveEndpoint, Port, World};

/// The quotes service's port.
#[derive(Debug)]
pub struct Quotes;
/// Never built: no test's world declares the endpoint.
#[derive(Debug)]
pub struct NoQuotes;
impl LiveEndpoint<Quotes> for NoQuotes {
    async fn call(&self, _req: String) -> Result<u32, CallError> {
        unreachable!("not built")
    }
}
impl Port for Quotes {
    const NAME: &'static str = "quotes";
    type Req = String;
    type Resp = u32;
    type Live<W: World> = NoQuotes;
    fn connect<W: World>(_w: &W, _addr: SocketAddr) -> NoQuotes {
        NoQuotes
    }
}

/// Asks the quotes service for `symbol`'s price: refused in a test's world (journaled
/// `quotes.declined call "<symbol>"`), which fails the test unless the test takes it.
#[track_caller]
pub fn ask<W: World>(w: &W, symbol: &str) -> Result<u32, CallError> {
    let ep = w.endpoint(Quotes, "10.0.0.5:7000".parse().expect("invariant: a literal socket address"));
    pollster::block_on(Endpoint::call(&ep, symbol.to_owned()))
}
