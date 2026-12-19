use core::marker::PhantomData;
use cleantest_contract::{Report, sut, verb};
#[derive(Debug)] pub enum Raw {}
#[sut(states = [Raw])]
#[derive(Debug, Report)]
pub struct Probe<S> { offset: f64, _s: PhantomData<S> }
#[sut(state = Raw)] impl Probe<Raw> { #[verb] pub fn zero(&mut self) { self.offset = 0.0; } }

fn main() {}
