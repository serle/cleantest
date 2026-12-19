//! In code, `return skip(..)`; in a scenario, `requires:` a capability the
//! type declares.
use std::path::Path;

use cleantest::{Capability, prelude::*};
use serde::Deserialize;

const FPGA: Capability = Capability::probed("fpga", || Path::new("/dev/xdma0_user").exists());

#[derive(Deserialize, Report)]
struct Pricer {
    priced: u32,
}

#[sut(capabilities = [FPGA])]
impl Pricer {
    #[verb]
    pub fn price(&mut self) {
        self.priced += 1;
    }
}

#[test]
fn an_spx_price_on_the_fpga() {
    if !FPGA.is_present() {
        return skip("no FPGA card on this host");
    }
    let mut p = Pricer { priced: 0 };
    p.price();
    expect(&p.priced).eq(1);
}

#[test]
fn a_scenario_that_needs_the_fpga() {
    Pricer::scenario("sut: { priced: 0 }\nrequires: [fpga]\nsteps: [ price ]\nexpect: { priced: 1 }").run();
}
