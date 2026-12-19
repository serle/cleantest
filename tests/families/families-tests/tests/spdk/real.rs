//! The suite on the installed SPDK, in the host's world. SPDK starts once in a process, so each rig
//! is a run of this test alone.
//!
//! | Variable | What it holds |
//! |---|---|
//! | `CLEANTEST_SPDK_RIG` | the rig, as `Rig` reads it; without it the suite is not run |
//! | `CLEANTEST_SPDK_TARGET` | the path of SPDK's `nvmf_tgt`: the suite's controller is then one that this test starts and stops, on 127.0.0.1 |

use std::{env, path::Path};

use cleantest_conformance::{Armed, Told};
use cleantest_sim_spdk::conformance::{Controller, GONE, Rig, Suite};
use devlib::test_util::absent;
use worldports::World;
use worldports_host::observed;

use super::target::Target;
use crate::support::{Counted, Host};

/// The host and the target beside it, which dies when a case asks.
struct OverTarget<W> {
    host: Host<W>,
    target: Option<Target>,
}

impl<W: World> Armed for OverTarget<W> {
    type World = W;

    fn world(&self) -> &W {
        self.host.world()
    }
    fn refuse_next(&self, entry: &'static str, reason: &'static str) {
        self.host.refuse_next(entry, reason);
    }
    fn told(&self, entry: &'static str) -> Told {
        self.host.told(entry)
    }
    fn provoke(&self, _: &str, condition: &str) -> bool {
        let Some(target) = self.target.as_ref().filter(|_| condition == GONE) else { return false };
        target.kill();
        true
    }
}

#[test]
fn the_real_library_passes_the_suite() {
    let Ok(rig) = env::var("CLEANTEST_SPDK_RIG") else {
        return absent("no rig is named in CLEANTEST_SPDK_RIG");
    };
    let mut rig = Rig::from_yaml(&rig).expect("the rig reads");
    let target = env::var("CLEANTEST_SPDK_TARGET").ok().map(|program| Target::start(Path::new(&program)));
    if let Some(target) = &target {
        rig.controller = Some(Controller::from_yaml(&target.controller()).expect("the target's controller reads"));
    }
    let watch = Counted::new();
    let host = Host {
        world: observed! { observer: watch.clone() },
        watch,
    };
    let report = Suite::new(rig).run(&OverTarget { host, target });
    println!("{report}");
    report.assert_passed();
}
