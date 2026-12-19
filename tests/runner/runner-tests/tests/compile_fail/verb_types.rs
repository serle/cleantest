//! Each method marked `#[verb]` here is a shape that cannot be a step: marking it is a compile
//! error at the method, carrying the text after `//~` on its line (`compile_fail.rs` checks it).
#![allow(missing_docs, unused_imports, dead_code, reason = "a fixture: only the marked error matters, not its unused items")]
use std::{borrow::Cow, future::Future, io, path::Path, pin::Pin, sync::Arc};

use cleantest::prelude::*;
use cleantest_contract::{Report, Sut, sut};
use serde::Deserialize;
use worldports::World;
use worldports_host::Host;

/// An order: reads from a step and reports.
#[derive(Clone, Debug, Deserialize, Report)]
pub struct Order {
    /// The strike.
    pub strike: u32,
}
/// An order with no `Clone`.
#[derive(Debug, Deserialize, Report)]
pub struct Unique {
    /// Its id.
    pub id: u32,
}
/// A value with neither `Deserialize` nor `Report`.
#[derive(Clone, Debug)]
pub struct Opaque;
/// A leg: no `Report`.
#[derive(Clone, Debug)]
pub struct Leg;
/// The matrix's refusal.
#[derive(Debug, Report)]
pub enum Refused {
    /// Full.
    Full,
}
/// Another refusal type that reports.
#[derive(Debug, Report)]
pub enum Other {
    /// Gone.
    Gone,
}
/// A `Result` under another name.
pub type Outcome<T> = Result<T, Refused>;
/// A strike, by alias.
pub type Strike = u32;

/// The shapes.
#[derive(Clone, Debug, Default, Deserialize, Report)]
pub struct Shapes {
    n: u32,
    buf: Vec<u8>,
    name: String,
    #[serde(skip)]
    #[report(skip)]
    legs: Vec<Leg>,
}
#[sut]
impl Shapes {
    #[verb]
    pub fn try_add(&mut self, x: u32) -> Result<(), Refused> {
        if x > 9 { Err(Refused::Full) } else { Ok(()) }
    }
    #[verb]
    pub fn no_de(&mut self, _o: Opaque) {} //~ `Opaque` has no `Deserialize`, so a step cannot hold this `#[verb]`'s argument
    #[verb]
    pub fn no_clone(&mut self, u: Unique) { //~ `Unique` is not `Clone`, so a step cannot lend this `#[verb]` its argument
        self.n = u.id;
    }
    #[verb]
    pub fn leg(&self) -> Option<&Leg> { //~ `Leg` has no `Report`
        self.legs.first()
    }
    #[verb]
    pub fn ptr(&self) -> *const u8 { //~ `*const u8` has no `Report`, so a step cannot show this `#[verb]`'s output
        self.buf.as_ptr()
    }
    #[verb]
    pub fn open(&mut self, _p: String) -> Result<(), Other> { //~ this `#[verb]` refuses with `Other`, and the SUT's refusal is `Refused`
        Err(Other::Gone)
    }
    #[verb]
    pub fn opaque_err(&mut self) -> Result<(), Opaque> { //~ this `#[verb]` refuses with `Opaque`, and the SUT's refusal is `Refused`
        Err(Opaque)
    }
    #[verb]
    pub fn outcome(&mut self) -> Outcome<u32> { //~ its output `Outcome<u32>` is a `Result` under another name
        Ok(self.n)
    }
    #[verb]
    pub fn boxed(&self) -> Box<dyn Fn()> { //~ `dyn Fn()` has no `Report`
        Box::new(|| {})
    }
    #[verb]
    pub fn fut(&self) -> Pin<Box<dyn Future<Output = ()> + '_>> { //~ `Pin<Box<dyn Future<Output = ()>>>` has no `Report`, so a step cannot show this `#[verb]`'s output
        Box::pin(async {})
    }
}

fn main() {}
