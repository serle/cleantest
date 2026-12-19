//! P1 with plain asserts and with the fluent checks, for the verdict re-measure; the free
//! form is `p1_builder.rs`.
use cleantest::expect;
use programs::sensors::{Debounce, Reading};

#[test]
fn p1_plain_asserts() {
    let mut filter = Debounce::builder().window_ms(50).build().unwrap();
    let readings = [(0, 71.5), (10, 72.0), (40, 72.4), (120, 70.1)];
    let alarms: Vec<u64> = readings.into_iter().filter_map(|(at, celsius)| filter.offer(Reading { at, celsius })).collect();
    assert_eq!(alarms, [0, 120]);
    assert_eq!(filter.suppressed(), 2);
}

#[test]
fn p1_fluent() {
    let mut filter = Debounce::builder().window_ms(50).build().unwrap();
    let readings = [(0, 71.5), (10, 72.0), (40, 72.4), (120, 70.1)];
    let alarms: Vec<u64> = readings.into_iter().filter_map(|(at, celsius)| filter.offer(Reading { at, celsius })).collect();
    expect(&alarms).eq([0, 120]);
    expect(&filter.suppressed()).eq(2);
}
