//! A world typestate with a listed kind: the scenario names the kind, `AnyPipe::<Anon>`, and
//! runs in the test world; the production-world instance names the one it drives.
use core::marker::PhantomData;

use cleantest::prelude::*;
use cleantest_contract::{Report, sut};
use serde::Deserialize;
use worldports::World;
use worldports_host::Host;

#[derive(Clone, Debug, Default, Deserialize, Report)]
/// A kind.
pub struct Anon;
#[derive(Debug)]
/// Idle.
pub enum Idle {}
#[sut(states = [Idle], kinds(K = [Anon]))]
#[derive(Debug, Report)]
/// A pipe of kind `K` in world `W`.
pub struct Pipe<K, S, W: World = Host> {
    kind: K,
    n: u32,
    w: W,
    #[report(skip)]
    _s: PhantomData<S>,
}
#[sut(state)]
impl<K: Default, W: World> Pipe<K, Idle, W> {
    /// A pipe of `n` in world `w`.
    pub fn in_world(w: W, n: u32) -> Self {
        Self {
            kind: K::default(),
            n,
            w,
            _s: PhantomData,
        }
    }
    /// Adds one.
    #[verb]
    pub fn bump(&mut self) {
        self.n += 1;
    }
}
#[test]
fn a_world_typestate_names_its_kind_and_runs_in_the_test_world() {
    AnyPipe::<Anon>::scenario("sut: 1\nsteps: [bump]\nexpect: { state: Idle, kind: Anon, n: 2 }").run();
}
