use core::marker::PhantomData;
use cleantest_contract::{Report, invariants, sut};
#[derive(Debug)] pub enum Raw {}
#[derive(Debug)] pub enum Calibrated {}
#[derive(Debug)] pub enum Spare {}
pub struct Scaled<U>(PhantomData<U>);
pub enum ScaledRaw {}
#[sut(states = [Raw, Scaled<Raw>, ScaledRaw])]
#[derive(Debug, Report)]
pub struct Probe<S> { offset: f64, _s: PhantomData<S> }

fn main() {}
