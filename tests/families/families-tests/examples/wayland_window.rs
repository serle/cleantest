//! The Wayland conformance cases in windows of the running desktop: under a minute, and
//! nobody's hands. It changes its own size and is minimised; three more windows then fill the
//! monitor. With the argument `restores` only those three, three times over.
//!
//! ```text
//! cargo run -p families-tests --features test_hw --example wayland_window
//! ```

use std::process::ExitCode;

use cleantest_sim_wayland::conformance::{Rig, Suite};
use families_tests::desktop::GpuPictures;
use worldports_host::Host;

/// What is known of the compositor, as the YAML of `Rig`.
const RIG: &str = "CLEANTEST_WAYLAND_RIG";

fn main() -> ExitCode {
    let rig = std::env::var(RIG).map_or_else(|_| Rig::default(), |yaml| Rig::from_yaml(&yaml).expect("the rig reads"));
    let (suite, pictures) = (Suite::new(rig), GpuPictures::default());
    let reports: Vec<_> = if std::env::args().nth(1).as_deref() == Some("restores") {
        (0..3).map(|_| suite.restores(&Host, &pictures)).collect()
    } else {
        vec![suite.in_a_window(&Host, &pictures)]
    };
    for report in &reports {
        println!("{report}");
    }
    if reports.iter().flat_map(cleantest_conformance::SuiteReport::cases).all(cleantest_conformance::CaseReport::is_accepted) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
