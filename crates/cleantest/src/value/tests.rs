//! The duration grammar, both ways.

use super::{Duration, parse_duration, show_duration};

#[test]
fn one_duration_grammar() {
    for (s, d) in [
        ("250ms", Duration::from_millis(250)),
        ("2s", Duration::from_secs(2)),
        ("0s", Duration::ZERO),
        ("3us", Duration::from_micros(3)),
        ("7ns", Duration::from_nanos(7)),
        ("2min", Duration::from_secs(120)),
        ("1h", Duration::from_secs(3600)),
        ("1.5s", Duration::from_millis(1500)),
        ("0.25ms", Duration::from_micros(250)),
    ] {
        assert_eq!(parse_duration(s), Ok(d), "{s}");
        assert_eq!(parse_duration(&show_duration(d)), Ok(d), "{s} round trip");
    }
    assert_eq!(show_duration(Duration::from_millis(1500)), "1500ms");
    assert_eq!(show_duration(Duration::from_secs(180)), "3min");
    assert_eq!(
        parse_duration("2m").map_err(|e| e.to_string()),
        Err("`2m` is not a duration: minutes are `min` (`m` is mebibytes)".into())
    );
    assert_eq!(parse_duration("0.5ns").map_err(|e| e.to_string()), Err("`0.5ns` is not a whole number of nanoseconds".into()));
    for bad in ["2", "-1s", "ms", "2 s", "2sec", "s2", "1.s", ".5s", "1.2.3s"] {
        assert!(parse_duration(bad).is_err(), "{bad}");
    }
}
