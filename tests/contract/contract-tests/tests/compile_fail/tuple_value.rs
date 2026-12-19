use core::marker::PhantomData;
use cleantest_contract::{Report, invariants, sut};
#[derive(Debug)] pub enum Raw {}
#[derive(Debug)] pub enum Calibrated {}
#[derive(Debug)] pub enum Spare {}
#[sut(states = [Raw, (Raw, Calibrated)])]
#[derive(Debug, Report)]
pub struct Probe<S, A> { offset: f64, _s: PhantomData<(S, A)> }

fn main() {}
