use core::marker::PhantomData;
use cleantest_contract::{Report, invariants, sut, verb};
#[derive(Debug)] pub enum Raw {}
#[derive(Debug)] pub enum Calibrated {}
#[derive(Debug)] pub enum Spare {}
#[sut(states = [Raw])]
#[derive(Debug, Report)]
pub struct Probe<S> { offset: f64, _s: PhantomData<S> }

#[sut(state)] impl Probe<Raw> { #[verb] pub fn prime(&mut self, f: impl FnOnce(&mut f64)) { f(&mut self.offset) } }

fn main() {}
