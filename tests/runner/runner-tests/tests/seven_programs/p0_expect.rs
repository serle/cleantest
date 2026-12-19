//! P0: a list compared with inline YAML, and a count with a plain value.
use cleantest::prelude::*;
use programs::sensors::{Debounce, Reading};

#[test]
fn a_burst_inside_the_window_raises_one_alarm() {
    let mut filter = Debounce::builder().window_ms(50).build().unwrap();
    let readings = [(0, 71.5), (10, 72.0), (40, 72.4), (120, 70.1)];
    let alarms: Vec<u64> = readings.into_iter().filter_map(|(at, celsius)| filter.offer(Reading { at, celsius })).collect();
    expect(&alarms).is("[0, 120]");
    expect(&filter.suppressed()).eq(2);
}
