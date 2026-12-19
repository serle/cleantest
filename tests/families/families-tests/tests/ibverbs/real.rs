//! The suite on a real card, in the host's world with an observer that refuses what a case
//! asks it to.
//!
//! It runs where `CLEANTEST_IBVERBS_RIG` holds a rig (the YAML of `Rig`); without it the test
//! says so and passes.

use std::{env, process::Command, sync::Arc};

use cleantest_conformance::{Armed, Told};
use cleantest_sim_ibverbs::conformance::{Rig, Suite};
use devlib::test_util::absent;
use worldports::World;
use worldports_host::observed;

use crate::support::Counted;

/// The host's world and the observer it tells.
struct Card<W> {
    world: W,
    watch: Arc<Counted>,
}

impl<W: World> Armed for Card<W> {
    type World = W;

    fn world(&self) -> &W {
        &self.world
    }

    fn refuse_next(&self, entry: &'static str, reason: &'static str) {
        self.watch.refuse_next(entry, reason);
    }

    fn told(&self, entry: &'static str) -> Told {
        self.watch.told(entry)
    }

    /// Runs the program `CLEANTEST_IBVERBS_PROVOKE` names, with the device and the condition:
    /// what brings a condition about is the machine's own.
    fn provoke(&self, device: &str, condition: &str) -> bool {
        let Some(program) = env::var_os("CLEANTEST_IBVERBS_PROVOKE") else { return false };
        Command::new(program).args([device, condition]).status().is_ok_and(|s| s.success())
    }
}

#[test]
fn a_real_card_passes_the_suite() {
    let Ok(rig) = env::var("CLEANTEST_IBVERBS_RIG") else {
        return absent("no rig is named in CLEANTEST_IBVERBS_RIG");
    };
    let rig = Rig::from_yaml(&rig).expect("the rig reads");
    let watch = Counted::new();
    let card = Card {
        world: observed! { observer: watch.clone() },
        watch,
    };
    let report = Suite::new(rig).run(&card);
    println!("{report}");
    report.assert_passed();
}
