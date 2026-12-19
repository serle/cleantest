use core::marker::PhantomData;
use cleantest_contract::{Report, invariants, sut, verb};
use cleantest::prelude::*;
use serde::{Deserialize, Deserializer};
use worldports::World;
use worldports_host::Host;
#[derive(Debug)] pub enum Raw {}
#[derive(Debug)] pub enum Calibrated {}
#[derive(Debug)] pub enum Spare {}
type R<T> = Result<T, String>;
#[sut(states = [Raw])]
#[derive(Debug, Report)]
pub struct Probe<S> { offset: f64, _s: PhantomData<S> }

#[sut(state)] impl Probe<Raw> { #[verb] pub fn calibrate(self) -> R<Probe<Raw>> { Ok(self) } }
impl<'de> Deserialize<'de> for Probe<Raw> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let offset = f64::deserialize(d)?;
        Ok(Probe { offset, _s: PhantomData })
    }
}
#[test]
fn an_aliased_result_is_named_at_load() {
    let f = AnyProbe::scenario("sut: 0.5\nsteps: [calibrate]").try_run().unwrap_err();
    println!("{f}");
}

fn main() {}
