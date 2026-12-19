//! A Pod field refuses a value that does not fit it; nothing is truncated.

use cleantest::Scenario;
use programs::quote::QuoteRow;

use crate::support::panic_text;

#[test]
fn a_value_wider_than_its_field_is_a_load_error() {
    for (strike, want) in [
        ("5000000000", "types.row.strike: 5000000000 does not fit u32 (0..=4294967295)"),
        ("-1", "types.row.strike: -1 does not fit u32 (0..=4294967295)"),
        ("'0x1_0000_0000'", "types.row.strike: 4294967296 does not fit u32 (0..=4294967295)"),
        ("12.5", "types.row.strike: `12.5` is not an integer (u32)"),
    ] {
        let r = panic_text(|| {
            let s = Scenario::from_yaml(&format!(
                "types:\n  row: {{ strike: {strike}, right: Call, bid_cents: 1250, ask_cents: 1270 }}\nchecks: {{ row: {{ strike: 5000, .. }} }}"
            ));
            let row: QuoteRow = s.build_pod("row");
            s.check("row", &row);
        })
        .expect("must fail");
        assert!(r.contains("failed: the scenario did not load\n"), "{r}");
        assert!(r.contains(&format!("  {want}\n")), "{r}");
    }
    // The widest value that fits builds and reads back exactly.
    let s = Scenario::from_yaml(
        "types:\n  row: { strike: 4294967295, right: Put, bid_cents: 18446744073709551615, ask_cents: 0 }\nchecks: { row: { strike: 4294967295, right: Put, bid_cents: 18446744073709551615, ask_cents: 0 } }",
    );
    let row: QuoteRow = s.build_pod("row");
    s.check("row", &row);
}
