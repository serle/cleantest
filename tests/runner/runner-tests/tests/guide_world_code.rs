//! A test builds its SUT in the scenario's world. The environment and the
//! files are the ones the scenario declares, and nothing from the machine.
use cleantest::prelude::*;
use programs::limits::{Limits, LimitsConfig};

#[test]
fn the_desk_loads_its_limits_from_its_world() {
    let s = Scenario::from_yaml(
        r#"
        world:
          env: { DESK_REGION: us-east }
          fs: { files: { /etc/desk/limits.txt: "50" } }
        "#,
    );
    let cfg = LimitsConfig { file: "/etc/desk/limits.txt".into() };
    let limits = Limits::in_world(s.world(), cfg).expect("the limits load");
    expect(&limits.allows(50)).eq(true);
    expect(&limits.allows(51)).eq(false);
}
