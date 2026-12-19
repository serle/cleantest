use core::marker::PhantomData;
use cleantest_contract::{Report, invariants, sut};
#[derive(Debug)] pub enum Raw {}
#[derive(Debug)] pub enum Calibrated {}
#[derive(Debug)] pub enum Spare {}
#[sut(states = [Raw, Calibrated])]
#[derive(Debug, Report)]
pub struct Probe<S> { state: u8, _s: PhantomData<S> }

fn main() {}
