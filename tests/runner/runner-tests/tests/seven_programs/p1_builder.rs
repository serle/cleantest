//! P1: inputs and named checks in YAML (`types:` and `checks:`), steps in code.
use cleantest::prelude::*;
use programs::sensors::{Debounce, Reading};

#[test]
fn a_burst_inside_the_window_raises_one_alarm() {
    let s = Scenario::from_yaml(
        r"
        types:
          filter: { window_ms: 50 }       # through Debounce's own builder
          readings: [[0, 71.5], [10, 72.0], [40, 72.4], [120, 70.1]]
        checks:
          alarms: [0, 120]
          suppressed: 2
        ",
    );
    let mut filter: Debounce = s.build("filter");
    let readings: Vec<(u64, f64)> = s.build("readings");
    let alarms: Vec<u64> = readings.into_iter().filter_map(|(at, celsius)| filter.offer(Reading { at, celsius })).collect();
    s.check("alarms", &alarms);
    s.check("suppressed", &filter.suppressed());
}

#[test]
fn a_zero_window_is_refused_by_the_builder() {
    let s = Scenario::from_yaml("types: { filter: { window_ms: 0 } }");
    let why = s.build_error::<Debounce>("filter");
    expect(&why).eq("window_ms must be at least 1");
}
