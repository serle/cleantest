//! `labels` lists each coverage label once, as a name with no spaces, written as a string.
use cleantest_contract::{Report, sut, verb};

#[derive(Debug, Report)]
pub struct A { n: u32 }
#[sut(labels = ["a.reached", "a.reached"])] //~ the label `a.reached` is listed twice
impl A { #[verb] pub fn tick(&mut self) { self.n += 1 } }

#[derive(Debug, Report)]
pub struct B { n: u32 }
#[sut(labels = [b_reached])] //~ `labels` lists the label names as strings
impl B { #[verb] pub fn tick(&mut self) { self.n += 1 } }

#[derive(Debug, Report)]
pub struct C { n: u32 }
#[sut(labels = ["c reached"])] //~ a label is a name with no spaces
impl C { #[verb] pub fn tick(&mut self) { self.n += 1 } }

fn main() {}
