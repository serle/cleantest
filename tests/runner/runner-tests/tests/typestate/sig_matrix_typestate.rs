//! The signature matrix for a typestate's blocks: an unmarked method of any shape compiles as
//! written and is no step; a marked one is a step, and what its types need of the kind is asked
//! at each kind the struct lists, never at the block's own bounds: a kind that lacks it is a
//! compile error there (`compile_fail/verb_kind.rs`), and a marked shape no kind could script is
//! one at the method (`compile_fail/verb_state.rs`).
#![expect(dead_code, clippy::ptr_arg, reason = "the matrix writes each shape as production code does, and an unmarked shape is never called")]
use std::{marker::PhantomData, pin::Pin};

use cleantest::prelude::*;
use cleantest_contract::{GiveBack, Report, sut};
use serde::Deserialize;

/// What a kind of block is.
pub trait Kind: Report + Default + 'static {
    /// Its configuration.
    type Cfg;
}
/// A kind whose configuration reads from a step.
#[derive(Clone, Debug, Default, Deserialize, Report)]
pub struct Anon;
/// Anon's configuration.
#[derive(Debug, Deserialize)]
pub struct AnonCfg {
    pub pages: u32,
}
impl Kind for Anon {
    type Cfg = AnonCfg;
}
/// A kind whose configuration does not read from a step, and which does not report as a value
/// of a step.
#[derive(Clone, Debug, Default, Deserialize, Report)]
pub struct Gpu;
/// Gpu's configuration: no `Deserialize`.
#[derive(Debug)]
pub struct GpuCfg;
impl Kind for Gpu {
    type Cfg = GpuCfg;
}

#[derive(Debug)]
pub enum Idle {}
#[derive(Debug)]
pub enum Busy {}
#[derive(Debug)]
pub enum Done {}

/// A block of kind `K`: the struct is named `P`, as a user may name a type.
#[sut(states = [Idle, Busy, Done], kinds(K = [Anon, Gpu]))]
#[derive(Debug, Deserialize, Report)]
pub struct P<K: Kind, S> {
    #[serde(default)]
    kind: K,
    pages: u32,
    #[serde(skip)]
    #[report(skip)]
    _s: PhantomData<S>,
}

/// A refusal that hands the block back in the state its transition was called on.
#[derive(Debug)]
pub struct Back<K: Kind>(P<K, Idle>);
impl<K: Kind> GiveBack for Back<K> {
    type Value = P<K, Idle>;
    type Refusal = &'static str;
    fn give_back(self) -> (Option<P<K, Idle>>, &'static str) {
        (Some(self.0), "busy")
    }
}
/// A refusal that hands it back in another state.
#[derive(Debug)]
pub struct Ahead<K: Kind>(P<K, Done>);
impl<K: Kind> GiveBack for Ahead<K> {
    type Value = P<K, Done>;
    type Refusal = &'static str;
    fn give_back(self) -> (Option<P<K, Done>>, &'static str) {
        (Some(self.0), "ahead")
    }
}

#[sut(state)]
impl<K: Kind> P<K, Idle> {
    #[verb]
    pub fn kind(&self) -> &K {
        &self.kind
    }
    pub fn set(&mut self, c: K::Cfg) {
        let _ = c;
        self.pages += 1;
    }
    #[verb]
    pub fn grow(&mut self, by: u32) {
        self.pages += by;
    }
    #[verb]
    pub fn fill(&mut self, out: &mut Vec<u8>) -> usize {
        out.len()
    }
    pub fn find(&self, name: Option<&str>) -> bool {
        name.is_some()
    }
    pub fn on(&mut self, f: &dyn Fn(u32)) {
        f(self.pages);
    }
    pub fn pinned(self: Pin<&mut Self>) {}
    #[verb]
    pub fn lookup<'a>(&'a self, name: &'a str) -> Option<&'a u32> {
        (name == "pages").then_some(&self.pages)
    }
    pub fn expect(&self) -> u32 {
        self.pages
    }
    #[verb]
    pub fn me(&mut self) -> &mut Self {
        self
    }
    #[verb]
    pub fn start(self) -> Result<P<K, Busy>, Back<K>> {
        if self.pages > 0 {
            Ok(P {
                kind: self.kind,
                pages: self.pages,
                _s: PhantomData,
            })
        } else {
            Err(Back(self))
        }
    }
    #[verb]
    pub fn leap(self) -> Result<P<K, Busy>, Ahead<K>> {
        Err(Ahead(P {
            kind: self.kind,
            pages: self.pages,
            _s: PhantomData,
        }))
    }
}

#[sut(state)]
impl<K: Kind> P<K, Busy> {
    #[verb]
    pub fn finish(self) -> P<K, Done> {
        P {
            kind: self.kind,
            pages: self.pages,
            _s: PhantomData,
        }
    }
}

/// A block of kind `K` where every listed kind's configuration reads from a step.
#[sut(states = [Idle], kinds(K = [Anon]))]
#[derive(Debug, Deserialize, Report)]
pub struct Q<K: Kind, S> {
    #[serde(default)]
    kind: K,
    pages: u32,
    #[serde(skip)]
    #[report(skip)]
    _s: PhantomData<S>,
}
#[sut(state)]
impl<K: Kind> Q<K, Idle> {
    #[verb]
    pub fn set(&mut self, c: K::Cfg) {
        let _ = c;
        self.pages += 1;
    }
}

#[test]
fn a_verb_whose_types_need_the_kind_is_asked_at_each_listed_kind() {
    // `Q` lists only `Anon`, whose configuration reads: `set` is a step.
    AnyQ::<Anon>::scenario("sut: { pages: 1 }\nsteps: [{ set: { pages: 2 } }]\nexpect: { pages: 2, .. }").run();
    // `P` lists `Gpu` too, so `set` is unmarked there: no step at any kind, and the method is
    // left as written. Marked, `Gpu` is a compile error at `c`'s type (`compile_fail/verb_kind.rs`).
    AnyP::<Anon>::scenario("sut: { pages: 1 }\nsteps: [{ kind: null, out: Anon }, { grow: 2 }, start, finish]\nexpect: { state: Done, pages: 3, .. }").run();
    AnyP::<Gpu>::scenario("sut: { pages: 1 }\nsteps: [{ kind: null, out: Gpu }, start]").run();
    let f = AnyP::<Gpu>::scenario("sut: { pages: 1 }\nsteps: [{ set: null }]").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("unknown step `set`");
    assert!(include_str!("../compile_fail/verb_kind.rs").contains("pub fn set(&mut self, c: K::Cfg) { //~ `GpuCfg: serde::Deserialize<'de>`"));
}

#[test]
fn the_marked_block_shapes_are_the_steps() {
    for step in ["{ fill: [1, 2] }", "{ lookup: pages }", "me"] {
        let r = AnyP::<Anon>::scenario(&format!("sut: {{ pages: 1 }}\nsteps: [{step}]")).try_run();
        if let Err(f) = r {
            let f = f.to_string();
            assert!(!f.contains("did not load"), "{step}: {f}");
        }
    }
    // Unmarked, each other shape is no step; marked, each is an error at the method
    // (`compile_fail/verb_state.rs`).
    let fx = include_str!("../compile_fail/verb_state.rs");
    for (step, why) in [
        ("find", "its argument `name` is `Option<&str>`, which holds a borrow"),
        ("on", "its argument `f` is `&dyn Fn(u32)`, a trait object"),
        ("pinned", "its receiver is `self: Pin<&mut Self>`"),
        ("expect", "`expect` is a word of the scenario language"),
    ] {
        let f = AnyP::<Anon>::scenario(&format!("sut: {{ pages: 1 }}\nsteps: [{step}]")).try_run().unwrap_err().to_string();
        assert!(f.contains(&format!("unknown step `{step}`")), "{step}: {f}");
        assert!(
            fx.lines().any(|l| l.contains(&format!("fn {step}")) && l.contains(&format!("//~ {why}"))),
            "{step}: not marked in verb_state.rs"
        );
    }
}

#[test]
fn a_refusal_handed_back_in_another_state_is_named_with_the_rule() {
    let f = AnyP::<Anon>::scenario("sut: { pages: 1 }\nsteps: [leap]").try_run().unwrap_err().to_string();
    expect(&f).contains_substring("hand the value back as `P<K, Idle>`");
}

#[test]
fn a_step_word_is_read_as_the_word() {
    let f = AnyP::<Anon>::scenario("sut: { pages: 1 }\nsteps:\n  - grow: 1\n  - expect: { state: Idle, pages: 2, .. }").try_run();
    assert!(f.is_ok(), "{f:?}");
}
