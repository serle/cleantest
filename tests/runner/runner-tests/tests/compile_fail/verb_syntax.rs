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
    pub fn new() -> Self { //~ `new` has no `self`: a function of `Shapes`, not a step
        Self::default()
    }
    #[verb]
    pub fn finish(self) -> u32 { //~ it takes `self`
        self.n
    }
    #[verb]
    pub fn pinned(self: Pin<&mut Self>) {} //~ its receiver is `self: Pin<&mut Self>`
    #[verb]
    pub fn shared(self: Arc<Self>) -> u32 { //~ its receiver is `self: Arc<Self>`
        self.n
    }
    #[verb]
    pub fn boxed_self(self: Box<Self>) {} //~ its receiver is `self: Box<Self>`
    #[verb]
    pub fn find(&self, name: Option<&str>) -> u32 { //~ its argument `name` is `Option<&str>`, which holds a borrow
        u32::from(name.is_some())
    }
    #[verb]
    pub fn on(&mut self, f: &dyn Fn(u32)) { //~ its argument `f` is `&dyn Fn(u32)`, a trait object
        f(self.n);
    }
    #[verb]
    pub fn on_box(&mut self, f: Box<dyn Fn(u32)>) { //~ its argument `f` is `Box<dyn Fn(u32)>`, a trait object
        f(self.n);
    }
    #[verb]
    pub fn on_fn(&mut self, f: fn(u32)) { //~ its argument `f` is `fn(u32)`, a function
        f(self.n);
    }
    #[verb]
    pub fn on_impl(&mut self, f: impl Fn(u32)) { //~ its argument `f` is an `impl Trait`
        f(self.n);
    }
    #[verb]
    pub fn on_ref_impl(&mut self, f: &impl Fn(u32)) { //~ its argument `f` is an `impl Trait`
        f(self.n);
    }
    #[verb]
    pub fn generic<T: Into<u32>>(&mut self, x: T) { //~ it is generic
        self.n = x.into();
    }
    #[verb]
    pub fn two_wild(&mut self, a: u32, _: u32) { //~ its argument 2 has no name
        self.n = a;
    }
    #[verb]
    pub fn raw(&mut self, p: *const u8) { //~ its argument `p` is `*const u8`, a pointer
        self.n = u32::from(p.is_null());
    }
    #[verb]
    pub fn iter(&self) -> impl Iterator<Item = &u8> + '_ { //~ it returns an `impl Trait`
        self.buf.iter()
    }
    #[verb]
    pub fn io(&mut self) -> io::Result<u32> { //~ its `Result` is an alias
        Ok(1)
    }
    #[verb]
    pub fn try_self(self) -> Result<Self, Refused> { //~ it takes `self`
        Ok(self)
    }
    #[verb]
    pub fn tag(&mut self, what: &'static str) { //~ its argument `what` is `&'static str`, a borrow that must outlive the step
        let _ = what;
    }
    #[verb]
    pub unsafe fn danger(&mut self) {} //~ an `unsafe fn`
    #[verb]
    pub fn expect(&self, why: String) -> u32 { //~ `expect` is a word of the scenario language
        u32::try_from(why.len()).unwrap_or(0)
    }
    #[verb]
    pub fn out(&self) -> u32 { //~ `out` is a word of the scenario language
        self.n
    }
    #[verb]
    pub fn never(&self) -> ! { //~ it never returns
        panic!("never")
    }
}

/// A ring generic over its item.
#[derive(Debug, Deserialize, Report)]
pub struct GRing<T> {
    items: Vec<T>,
}
#[sut]
impl<T: Clone> GRing<T> {
    #[verb]
    pub fn push(&mut self, x: T) { //~ its argument `x` names a parameter of the impl
        self.items.push(x);
    }
}
/// A pacer generic over its world.
#[derive(Debug, Report)]
pub struct Pacer<W: World = Host> {
    w: W,
}
#[sut]
impl<W: World> Pacer<W> {
    pub fn in_world(w: W) -> Self {
        Self { w }
    }
    #[verb]
    pub fn world(&self) -> &W { //~ its output names the world `W`
        &self.w
    }
    #[verb]
    pub fn join(&mut self, _w: &W) {} //~ its argument `_w` names the world `W`
}
/// A view that borrows its bytes.
#[derive(Debug, Report)]
pub struct View<'a> {
    bytes: &'a [u8],
}
#[sut]
impl<'a> View<'a> {
    #[verb]
    pub fn swap(&mut self, b: &'a [u8]) { //~ its argument `b` borrows for `'a`
        self.bytes = b;
    }
}

fn main() {}
