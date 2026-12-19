//! The load-time refusals a typestate adds, beyond the walk's (`typestate_p6.rs`,
//! `typestate_block.rs`): a start `sut:` cannot build, a combination of values no block gives
//! verbs to, and a verb no state has.
use core::marker::PhantomData;

use cleantest::prelude::*;
use cleantest_contract::{Report, sut};
use programs::block::{Anon, AnyBlock};

/// Idle.
#[derive(Debug)]
pub enum Idle {}
/// Busy.
#[derive(Debug)]
pub enum Busy {}

/// A pump with no `Deserialize`: its start is built in code. `Busy` has no block of its own:
/// its only verb is the shared `drain`.
#[sut(states = [Idle, Busy])]
#[derive(Debug, Report)]
pub struct Pump<S> {
    rate: u32,
    _s: PhantomData<S>,
}
#[sut(state)]
impl Pump<Idle> {
    /// Start pumping.
    #[must_use]
    #[verb]
    pub fn start(self) -> Pump<Busy> {
        Pump { rate: self.rate, _s: PhantomData }
    }
}
/// Every state can be drained. A block generic in every argument says `state`: plain `#[sut]`
/// there is an ordinary SUT's.
#[sut(state)]
impl<S> Pump<S> {
    /// Drain.
    #[verb]
    pub fn drain(&mut self) {
        self.rate = 0;
    }
}

/// Shut.
#[derive(Debug)]
pub enum Shut {}
/// Open.
#[derive(Debug)]
pub enum Open {}
/// Held here.
#[derive(Debug)]
pub enum Local {}
/// Held by another site.
#[derive(Debug)]
pub enum Remote {}

/// A valve: its position `P` and who holds it, `H`. Four combinations; `(Open, Remote)` has no
/// block, so a script that reaches it can perform nothing there.
#[sut(states(P = [Shut, Open], H = [Local, Remote]))]
#[derive(Debug, Report)]
pub struct Valve<P, H> {
    flow: u32,
    _s: PhantomData<fn() -> (P, H)>,
}
#[sut(state)]
impl Valve<Shut, Local> {
    /// Opens it here.
    #[must_use]
    #[verb]
    pub fn open(self) -> Valve<Open, Local> {
        Valve { flow: 10, _s: PhantomData }
    }
    /// Opens it from the other site.
    #[must_use]
    #[verb]
    pub fn open_remotely(self) -> Valve<Open, Remote> {
        Valve { flow: 10, _s: PhantomData }
    }
}
#[sut(state)]
impl Valve<Open, Local> {
    /// Shuts it.
    #[must_use]
    #[verb]
    pub fn close(self) -> Valve<Shut, Local> {
        Valve { flow: 0, _s: PhantomData }
    }
}

#[test]
fn a_start_with_no_deserialize_names_the_door_in_code() {
    let f = AnyPump::scenario("sut: { rate: 3 }\nsteps: [start]").try_run().unwrap_err();
    expect(&f.to_string()).contains_substring(
        "`sut:` builds AnyPump's first declared state, `Pump<Idle>`, through its `Deserialize`, which it does not have: build the start in code and pass it with `.with_sut(start)`",
    );
}

#[test]
fn a_state_with_no_block_of_its_own_has_the_shared_verbs() {
    AnyPump::scenario(
        "
        steps: [start, drain]
        expect: { state: Busy, rate: 0 }
        ",
    )
    .with_sut(Pump::<Idle> { rate: 3, _s: PhantomData })
    .run();
}

#[test]
fn a_combination_no_block_covers_has_no_verbs_and_a_script_using_one_fails_at_load() {
    let f = AnyValve::scenario("steps: [open_remotely, close]")
        .with_sut(Valve::<Shut, Local> { flow: 0, _s: PhantomData })
        .try_run()
        .unwrap_err()
        .to_string();
    expect(&f).contains_substring("failed: the scenario did not load");
    expect(&f).contains_substring("at steps[1] `close`: `close` is not a verb of state OpenRemote (reached by steps[0] `open_remotely`); it is a verb of OpenLocal");
}

#[test]
fn a_script_may_end_in_a_combination_with_no_verbs() {
    AnyValve::scenario(
        "
        steps: [open_remotely]
        expect: { state: OpenRemote, flow: 10 }
        ",
    )
    .with_sut(Valve::<Shut, Local> { flow: 0, _s: PhantomData })
    .run();
}

#[test]
fn a_verb_no_state_has_is_an_unknown_step() {
    let f = AnyBlock::<Anon>::scenario("sut: { len: 4096 }\nsteps: [map]").try_run().unwrap_err();
    expect(&f.to_string()).contains_substring(
        "unknown step `map`; AnyBlock's steps: place, len, is_empty, pages_off_node, populate, reach, prime_zeroed, as_slice, as_mut_slice, publish, quiesce, refresh, name, release, release_into",
    );
}

/// A medium a tank may vent.
pub trait Vented {}
/// Air.
#[derive(Debug, Default)]
pub struct Air;
impl Vented for Air {}
/// Empty.
#[derive(Debug)]
pub enum Empty {}
/// Full.
#[derive(Debug)]
pub enum Full {}

/// A tank of medium `M`, which it holds, so `M` stays generic on the machine (`AnyTank<M>`). Its
/// block for `Full` narrows `M` to `Vented`; the machine is written for each listed medium, so
/// the block is found at `Air`.
#[sut(states = [Empty, Full], kinds(M = [Air]))]
#[derive(Debug, Report)]
pub struct Tank<M, S> {
    #[report(skip)]
    medium: M,
    level: u32,
    _s: PhantomData<S>,
}
#[sut(state)]
impl<M> Tank<M, Empty> {
    /// Fills it.
    #[must_use]
    #[verb]
    pub fn fill(self) -> Tank<M, Full> {
        Tank {
            medium: self.medium,
            level: 100,
            _s: PhantomData,
        }
    }
}
/// Every vented tank can vent when full.
#[sut(state)]
impl<M: Vented> Tank<M, Full> {
    /// Vents it.
    #[verb]
    pub fn vent(&mut self) {
        self.level = 0;
    }
}

/// A block whose own bounds narrow a parameter the machine keeps generic is found at each listed
/// kind: `vent` is a verb of `Full` for `Air`.
#[test]
fn a_block_narrower_than_the_machine_is_found_at_its_kind() {
    AnyTank::<Air>::scenario("steps: [fill, vent]\nexpect: { state: Full, level: 0 }\n")
        .with_sut(Tank::<Air, Empty> {
            medium: Air,
            level: 0,
            _s: PhantomData,
        })
        .run();
}
