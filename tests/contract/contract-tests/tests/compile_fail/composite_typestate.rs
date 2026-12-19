use core::marker::PhantomData;
use cleantest_contract::{Report, sut, verb};
#[derive(Debug)] pub enum Raw {}
#[sut(states = [Raw])]
#[derive(Debug, Report)]
pub struct Probe<S> { offset: f64, _s: PhantomData<S> }
#[sut(state)] impl Probe<Raw> { #[verb] pub fn zero(&mut self) { self.offset = 0.0; } }
#[derive(Debug, Report, serde::Deserialize)]
pub struct Counter { n: u32 }
#[sut] impl Counter { #[verb] pub fn bump(&mut self) { self.n += 1; } }
#[sut]
pub struct Bench { probe: AnyProbe, counter: Counter }

fn main() {}
