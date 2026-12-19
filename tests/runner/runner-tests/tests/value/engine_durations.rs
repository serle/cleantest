//! One duration grammar (`ns us ms s min h`, a fraction when whole nanoseconds; `m` is never
//! minutes) for operands and keys, and one writer (largest exact integer unit).

use std::time::Duration;

use cleantest::{SutExt, expect};
use programs::blotter::Blotter;

use crate::support::caught;

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn durations_read_and_write_one_way() {
    let t = Duration::from_millis(1500);
    expect(&t).eq("1.5s").eq("1500ms").lt("2min").gt("0.001min").is("1.5s").is("{ $lt: 2min, $ge: 1500000us }");
    let r = caught(|| {
        expect(&Duration::from_secs(120)).lt("1min").ge(Duration::from_secs(180));
    });
    assert!(r.contains("  Duration::from_secs(120): expected < 1min, got 2min\n"), "{r}");
    assert!(r.contains("  Duration::from_secs(120): expected >= 3min, got 2min\n"), "{r}");
    let r = caught(|| {
        expect(&t).eq("2m");
    });
    assert!(r.contains("  t: `2m` is not a duration: minutes are `min` (`m` is mebibytes)\n"), "{r}");
    let r = caught(|| {
        expect(&t).is("{ $lt: 2 }");
    });
    assert!(r.contains("  t: expected < 2, got 1500ms (a duration and an int do not compare)\n"), "{r}");
    let r = caught(|| {
        expect(&t).is("{ $lt: 0.5ns }");
    });
    assert!(r.contains("  t: `0.5ns` is not a whole number of nanoseconds\n"), "{r}");
    let r = caught(|| {
        expect(&t).is("{ $lt: 2 sec }");
    });
    assert!(
        r.contains("  t: `2 sec` is not a duration: write a number and one unit, ns, us, ms, s, min or h (`250ms`, `1.5s`, `2min`)\n"),
        "{r}"
    );
}

#[test]
fn scenario_keys_take_the_same_grammar() {
    let base = "world: { clock: { at: 0 } }\nsut: { close: 2026-12-04T21:00:00Z }\nsteps: ";
    let f = Blotter::scenario(&format!("{base}[{{ clock.advance: 2m }}]")).try_run().unwrap_err();
    expect(&f.to_string()).contains_substring("`2m` is not a duration: minutes are `min` (`m` is mebibytes)");
    // `1.5s` and `2min` load (the run may still say it checks nothing: not a duration error).
    let r = Blotter::scenario(&format!("{base}[{{ clock.advance: 1.5s }}, {{ clock.advance: 2min }}]")).try_run();
    assert!(!r.is_err_and(|f| f.to_string().contains("is not a duration") || f.to_string().contains("whole number of nanoseconds")));
}
