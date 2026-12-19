use core::marker::PhantomData;
use cleantest_contract::{Report, invariants, sut, verb}; use worldports::World; use worldports_host::Host;
#[derive(Debug)] pub enum Raw {}
#[derive(Debug)] pub enum Calibrated {}
#[derive(Debug)] pub enum Spare {}
#[sut(states = [Raw])]
#[derive(Debug, Report)]
pub struct Probe<S, W: World = Host> { w: W, offset: f64, _s: PhantomData<S> }
#[sut(state)] impl<W: World> Probe<Raw, W> { #[verb] pub fn zero(&mut self) { self.offset = 0.0; } }
fn finite(p: &Probe<Raw>, _: cleantest_contract::Detail<'_>) -> bool { p.offset.is_finite() }
invariants!(impl Probe<Raw>: finite);

fn main() {}
