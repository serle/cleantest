use core::marker::PhantomData;
use cleantest_contract::{Report, sut, verb};
#[derive(Debug)] pub enum Raw {}
#[derive(Debug)] pub enum Calibrated {}
#[sut(states = [Raw, Calibrated])]
#[derive(Debug, Report)]
pub struct Probe<S> { offset: f64, _s: PhantomData<S> }

#[sut(states = [Raw, Calibrated])] impl Probe<Raw> { pub fn tare(&mut self) { self.offset = 0.0 } }
#[sut(steps)] impl Probe<Calibrated> { #[verb] pub fn read(&self) -> f64 { self.offset } }

fn main() {}
