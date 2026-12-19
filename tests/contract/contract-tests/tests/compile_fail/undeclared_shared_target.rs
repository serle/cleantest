use core::marker::PhantomData;
use cleantest_contract::{Report, invariants, sut, verb};
#[derive(Debug)] pub enum Raw {}
#[derive(Debug)] pub enum Calibrated {}
#[derive(Debug)] pub enum Spare {}
pub enum Open {}
pub enum Local {}
pub enum Remote {}
#[sut(states(S = [Raw, Open], H = [Local, Remote]))]
#[derive(Debug, Report)]
pub struct Valve<S, H> { flow: u32, _s: PhantomData<fn() -> (S, H)> }

#[sut(state)] impl<H> Valve<Raw, H> { #[verb] pub fn calibrate(self) -> Valve<Calibrated, H> { Valve { flow: self.flow, _s: PhantomData } } }

fn main() {}
