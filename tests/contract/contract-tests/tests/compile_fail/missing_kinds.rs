use core::marker::PhantomData;
use cleantest_contract::{Report, sut};
#[derive(Debug)] pub enum Raw {}
#[sut(states = [Raw])]
#[derive(Debug, Report)]
pub struct Probe<K, S> { kind: K, _s: PhantomData<S> }

fn main() {}
