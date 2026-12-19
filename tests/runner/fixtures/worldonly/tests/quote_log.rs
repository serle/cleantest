//! The quote log on a test world: a mark is recorded and read back, and a fault on its sync site
//! reaches the caller after the write it follows.

use cleantest::prelude::*;
use worldonly::QuoteLog;

#[test]
#[cfg_attr(miri, ignore = "names a site")]
fn a_mark_is_recorded_and_a_failed_seal_reaches_the_caller() {
    let s = Scenario::from_yaml(
        "world:\n  fs: { files: { /marks: '' } }\n  faults: { quotes.seal: { fail: EIO, nth: 2 } }\nchecks: { first: \"SPX 5800C 12.4\\n\", second: 5, unsealed: \"SPX 5800C 12.55\\n\" }",
    );
    let log = QuoteLog::new(s.world(), "/marks");
    log.record("SPX 5800C", 12.40).expect("the first record is sealed");
    s.check("first", &log.last().expect("the file was written"));
    let e = log.record("SPX 5800C", 12.55).expect_err("the second seal fails");
    s.check("second", &e.raw_os_error().unwrap_or_default());
    // The write before the seal went through, so the failure was the seal's.
    s.check("unsealed", &log.last().expect("the file was written"));
}
