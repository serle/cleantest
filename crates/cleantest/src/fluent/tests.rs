//! Source labels, unit-tested.

use super::label::label_at;

#[test]
fn exact_callee_labels() {
    for (text, skip, want) in [
        ("expect(&quote.bid).gt(0);", 0, Some("quote.bid")),
        ("cleantest::expect(&x).eq(1)", 0, Some("x")),
        ("check(&book.levels).len(2)", 0, None),
        ("expect_consistently(&clock, || book.crossed())", 1, Some("|| book.crossed()")),
        ("expect(&m[\")\"]).eq(1)", 0, Some("m[\")\"]")),
        ("expect(&m[')']).eq(1)", 0, Some("m[')']")),
        ("expect(&f::<'a>(r#\"a)\"#, 'b')).eq(1)", 0, Some("f::<'a>(r#\"a)\"#, 'b')")),
        ("expect(\n    &quote\n        .bid,\n)", 0, Some("quote .bid")),
        ("expect_eventually(&clock, || book.best_bid()).some(5)", 1, Some("|| book.best_bid()")),
        ("expect::<u32>(&x)", 0, Some("x")),
        ("check!(x).eq(1)", 0, None),
        ("(expect)(&x)", 0, None),
        ("expect(/* ) */ &x)", 0, Some("/* ) */ &x")),
    ] {
        assert_eq!(label_at(text, skip).as_deref(), want, "{text}");
    }
}
