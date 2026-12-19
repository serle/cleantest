use core::marker::PhantomData;
use cleantest_contract::{Report, invariants, sut};
#[derive(Debug)] pub enum Raw {}
#[derive(Debug)] pub enum Calibrated {}
#[derive(Debug)] pub enum Spare {}
pub enum A1 {} pub enum A2 {} pub enum A3 {} pub enum A4 {} pub enum A5 {}
pub enum B1 {} pub enum B2 {} pub enum B3 {} pub enum B4 {}
pub enum C1 {} pub enum C2 {} pub enum C3 {} pub enum C4 {}
#[sut(states(S = [A1, A2, A3, A4, A5], H = [B1, B2, B3, B4], M = [C1, C2, C3, C4]))]
#[derive(Debug, Report)]
pub struct Valve<S, H, M> { flow: u32, _s: PhantomData<fn() -> (S, H, M)> }

fn main() {}
