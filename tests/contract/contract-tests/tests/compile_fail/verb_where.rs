use core::marker::PhantomData;
use cleantest_contract::{Report, invariants, sut, verb};
#[derive(Debug)] pub enum Raw {}
#[derive(Debug)] pub enum Calibrated {}
#[derive(Debug)] pub enum Spare {}
#[sut(states = [Raw])]
#[derive(Debug, Report)]
pub struct Probe<S> { offset: f64, _s: PhantomData<S> }

#[sut(state)] impl Probe<Raw> { #[verb] pub fn tune<T>(&mut self, t: T) where T: Into<f64> { self.offset = t.into(); } }

fn main() {}
