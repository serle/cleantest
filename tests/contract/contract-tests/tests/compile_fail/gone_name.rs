use core::marker::PhantomData;
use cleantest_contract::{Report, invariants, sut};
#[derive(Debug)] pub enum Raw {}
#[derive(Debug)] pub enum Calibrated {}
#[derive(Debug)] pub enum Spare {}
pub enum Gone {}
#[sut(states = [Raw, Gone])]
#[derive(Debug, Report)]
pub struct Probe<S> { offset: f64, _s: PhantomData<S> }

fn main() {}
