//! The signature matrix's generic rows: a type generic over its item, a type with a lifetime, a
//! world SUT whose world is never a step's value, and a plain block beside them, each scripted at
//! the instance a test names.
#![expect(dead_code, clippy::ptr_arg, reason = "a row writes its shape as production code does, and an unmarked shape is never called")]
use cleantest::prelude::*;
use cleantest_contract::{Report, sut};
use serde::Deserialize;
use worldports::World;
use worldports_host::Host;

/// A ring generic over its item: what a verb needs of `T` is asked of the instance a test names.
#[derive(Debug, Deserialize, Report)]
pub struct GRing<T> {
    items: Vec<T>,
}
/// A refusal generic over the item.
#[derive(Debug, Report)]
pub enum GErr<T> {
    /// Empty, with the last item seen.
    Empty(Option<T>),
}
#[sut]
impl<T: Clone> GRing<T> {
    /// Unmarked: its argument names `T` (marked, the compile-fail case `verb_syntax`).
    pub fn push(&mut self, x: T) {
        self.items.push(x);
    }
    #[verb]
    pub fn peek(&self) -> Option<&T> {
        self.items.last()
    }
    #[verb]
    pub fn len(&self) -> usize {
        self.items.len()
    }
    #[verb]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    #[verb]
    pub fn take(&mut self) -> Result<T, GErr<T>> {
        self.items.pop().ok_or(GErr::Empty(None))
    }
    #[verb]
    pub fn grow(&mut self, by: usize) {
        self.items.reserve(by);
    }
}

/// An item with neither `Deserialize` nor `Report`: `GRing<Plain>` compiles, and is no SUT.
#[derive(Clone, Debug)]
pub struct Plain;

#[test]
fn a_generic_impl_is_scripted_at_the_instance_a_test_names() {
    let _plain: GRing<Plain> = GRing { items: vec![Plain] };
    GRing::<u64>::scenario(
        "
        sut: { items: [1] }
        steps:
          - grow: 2
          - peek:
            out: 1
          - take:
            out: 1
          - take:
            expect_error: { Empty: null }
          - len:
            out: 0
        ",
    )
    .run();
    let mut r = GRing::<u64> { items: vec![] };
    r.push(3);
    assert!(include_str!("../compile_fail/verb_syntax.rs").contains("fn push(&mut self, x: T) { //~ its argument `x` names a parameter of the impl"));
}

/// A view that borrows its bytes: scripted as `View<'static>`.
#[derive(Debug, Report)]
pub struct View<'a> {
    bytes: &'a [u8],
}
#[sut]
impl<'a> View<'a> {
    #[verb]
    pub fn len(&self) -> usize {
        self.bytes.len()
    }
    #[verb]
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }
    #[verb]
    pub fn bytes(&self) -> &'a [u8] {
        self.bytes
    }
    pub fn swap(&mut self, b: &'a [u8]) {
        self.bytes = b;
    }
}

#[test]
fn a_type_with_a_lifetime_is_scripted_with_its_lifetime_static() {
    View::scenario("steps: [{ len: null, out: 2 }, { bytes: null, out: [1, 2] }]").with_sut(View { bytes: &[1, 2] }).run();
    assert!(include_str!("../compile_fail/verb_syntax.rs").contains("fn swap(&mut self, b: &'a [u8]) { //~ its argument `b` borrows for `'a`"));
}

/// A pacer generic over its world: its world is its door, never a step's value.
#[derive(Debug, Report)]
pub struct Pacer<W: World = Host> {
    w: W,
    ticks: u32,
}
#[sut]
impl<W: World> Pacer<W> {
    /// Returns a pacer in world `w`.
    pub fn in_world(w: W) -> Self {
        Self { w, ticks: 0 }
    }
    #[verb]
    pub fn tick(&mut self) {
        self.ticks += 1;
    }
    pub fn world(&self) -> &W {
        &self.w
    }
    pub fn join(&mut self, _w: &W) {}
    #[verb]
    pub fn ticks(&self) -> u32 {
        self.ticks
    }
}

#[test]
fn a_world_sut_never_takes_or_shows_its_world_as_a_step() {
    Pacer::scenario("steps: [tick, tick, { ticks: null, out: 2 }]").run();
    // Marked, each is an error at the method (`compile_fail/verb_syntax.rs`).
    let fx = include_str!("../compile_fail/verb_syntax.rs");
    assert!(fx.contains("fn world(&self) -> &W { //~ its output names the world `W`"));
    assert!(fx.contains("fn join(&mut self, _w: &W) {} //~ its argument `_w` names the world `W`"));
}

/// An awaited SUT with a buffer argument.
#[derive(Debug, Default, Deserialize, Report)]
pub struct Feed {
    n: u32,
}
#[sut]
impl Feed {
    #[verb]
    pub async fn read(&mut self, out: &mut Vec<u8>) -> usize {
        self.n += 1;
        out.len()
    }
    #[verb]
    pub async fn peek(&self) -> u32 {
        self.n
    }
}

#[tokio::test]
async fn an_awaited_sut_takes_the_same_shapes() {
    Feed::scenario("steps: [{ read: [1, 2], out: 2 }, { peek: null, out: 1 }]").with_sut(Feed::default()).run().await;
}
