use core::marker::PhantomData;
use cleantest_contract::{Report, sut};
#[derive(Debug)] pub enum Raw {}
#[sut(states = [Raw])]
#[derive(Debug, Report, serde::Deserialize)]
pub struct Probe<S> { #[serde(rename = "state")] phase: u8, #[serde(skip)] _s: PhantomData<S> }

fn main() {}
