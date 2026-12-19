//! Strings, and a regex that must match the whole string.
use cleantest::prelude::*;

#[test]
fn an_spx_weekly_symbol_reads_as_one() {
    // OCC form: the root padded to six characters, the expiry YYMMDD, C or P, the strike x1000.
    let symbol = "SPXW  250117C05000000";
    expect(&symbol).starts_with("SPXW  ").ends_with("000").contains_substring("C0500");
    expect(&symbol).matches_regex(r"SPXW  \d{6}[CP]\d{8}");
}
