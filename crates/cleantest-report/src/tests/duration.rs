//! The duration grammar: what reads, what is refused and why, and that `show` reads back.

use core::time::Duration;

use crate::{
    __private::{DurationError, parse_duration},
    duration::show,
};

#[test]
fn each_unit_reads() {
    assert_eq!(parse_duration("250ms"), Ok(Duration::from_millis(250)));
    assert_eq!(parse_duration("1.5s"), Ok(Duration::from_millis(1500)));
    assert_eq!(parse_duration("2min"), Ok(Duration::from_secs(120)));
    assert_eq!(parse_duration("1h"), Ok(Duration::from_secs(3600)));
    assert_eq!(parse_duration("7us"), Ok(Duration::from_micros(7)));
    assert_eq!(parse_duration("0ns"), Ok(Duration::ZERO));
}

#[test]
fn a_bad_text_is_refused_with_its_reason() {
    assert!(matches!(parse_duration("3m"), Err(DurationError::Minutes(_))));
    assert!(matches!(parse_duration("1.5ns"), Err(DurationError::Fractional(_))));
    assert!(matches!(parse_duration("ten s"), Err(DurationError::NotADuration(_))));
    assert!(matches!(parse_duration("1."), Err(DurationError::NotADuration(_))));
    assert!(matches!(parse_duration(".5s"), Err(DurationError::NotADuration(_))));
    assert!(matches!(parse_duration("99999999999999999999999h"), Err(DurationError::TooLong(_) | DurationError::NotADuration(_))));
}

#[test]
fn show_writes_the_largest_exact_unit_and_reads_back() {
    for d in [
        Duration::ZERO,
        Duration::from_secs(2),
        Duration::from_millis(1500),
        Duration::from_secs(180),
        Duration::from_nanos(7),
        Duration::MAX,
    ] {
        let text = show(d);
        assert_eq!(parse_duration(&text), Ok(d), "{text}");
    }
    assert_eq!(show(Duration::from_millis(1500)), "1500ms");
    assert_eq!(show(Duration::from_secs(180)), "3min");
}
