use core::marker::PhantomData;
use cleantest_contract::{Report, invariants, sut, verb}; use worldports::World; use worldports_host::Host;
#[derive(Debug)] pub enum Raw {}
#[derive(Clone, Debug, Default, Report)] pub struct Anon;
#[derive(Clone, Debug, Default, Report)] pub struct Hugetlb;
#[sut(states = [Raw], kinds(K = [Anon, Hugetlb]))]
#[derive(Debug, Report)]
pub struct Probe<K, S, W: World = Host> { w: W, kind: K, offset: f64, _s: PhantomData<S> }
#[sut(state)] impl<K, W: World> Probe<K, Raw, W> { #[verb] pub fn zero(&mut self) { self.offset = 0.0; } }
fn finite(p: &Probe<Anon, Raw>, _: cleantest_contract::Detail<'_>) -> bool { p.offset.is_finite() }
invariants!(impl Probe<Anon, Raw>: finite);

fn main() {}
