use core::marker::PhantomData;
use cleantest_contract::{Report, invariants, sut};
use worldports::World;
use worldports_host::Host;
#[derive(Debug)] pub enum Raw {}
#[derive(Debug)] pub enum Calibrated {}
#[derive(Debug)] pub enum Spare {}
#[sut(states(S = [Raw], W = [Host]))]
#[derive(Debug, Report)]
pub struct Probe<S, W: World = Host> { w: W, _s: PhantomData<S> }

fn main() {}
