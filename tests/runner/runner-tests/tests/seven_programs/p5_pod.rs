//! P5: a Pod row built from named fields and compared field by field (no serde on the type).
use cleantest::prelude::*;
use programs::quote::QuoteRow;
use zerocopy::IntoBytes;

#[test]
fn a_quote_row_built_by_field_reads_back_by_field() {
    let s = Scenario::from_yaml(
        r"
        types:
          row: { strike: 5000, right: Call, bid_cents: 1250, ask_cents: 1270 }
        checks:
          row: { strike: 5000, right: Call, bid_cents: 1250, ask_cents: 1270 }
          bytes: 24
          mid_cents: 1260
        ",
    );
    let row: QuoteRow = s.build_pod("row");
    s.check("row", &row);
    s.check("bytes", &row.as_bytes().len());
    s.check("mid_cents", &row.mid_cents());
}
