use core::marker::PhantomData;
use cleantest_contract::{Report, invariants, sut, verb};
#[derive(Debug)] pub enum Raw {}
#[derive(Debug)] pub enum Calibrated {}
#[derive(Debug)] pub enum Spare {}
#[sut(states(S = [Raw]))]
#[derive(Debug, Report)]
pub struct Probe<S, T = f64> { #[report(skip)] offset: T, _s: PhantomData<S> }
#[sut(state)] impl<T> Probe<Raw, T> { #[verb] pub fn zero(&mut self) where T: Default { self.offset = T::default(); } }

fn main() {}
