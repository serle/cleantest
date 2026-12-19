use core::marker::PhantomData;
use cleantest_contract::{Report, invariants, sut, verb};
#[derive(Debug)] pub enum Raw {}
#[derive(Debug)] pub enum Calibrated {}
#[derive(Debug)] pub enum Spare {}
#[sut(states = [Raw])]
#[derive(Debug, Report)]
pub struct Probe<S> { offset: f64, _s: PhantomData<S> }

#[sut(state)] impl Probe<Raw> { #[verb] pub fn zero(&mut self) { self.offset = 0.0; } }
#[sut(state)] impl Probe<Raw> { #[verb] pub fn one(&mut self) { self.offset = 1.0; } }

fn main() {}
