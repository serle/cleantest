use core::marker::PhantomData;
use cleantest_contract::{Report, invariants, sut, verb};
#[derive(Debug)] pub enum Raw {}
#[derive(Debug)] pub enum Calibrated {}
#[derive(Debug)] pub enum Spare {}
#[sut(states = [Raw, Calibrated])]
#[derive(Debug, Report)]
pub struct Probe<S> { offset: f64, _s: PhantomData<S> }

#[sut(state)] impl Probe<Raw> { #[verb] pub fn spare(self) -> Probe<Spare> { Probe { offset: self.offset, _s: PhantomData } } }
#[sut(state)] impl Probe<Calibrated> { #[verb] pub fn zero(&mut self) { self.offset = 0.0; } }

fn main() {}
