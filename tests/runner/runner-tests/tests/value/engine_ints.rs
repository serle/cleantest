//! Integers are exact at every width; `u128` above `i128::MAX` is never clamped.

use cleantest::expect;

use crate::support::panic_text;

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn u128_max_is_not_u128_max_minus_one() {
    let top = u128::MAX;
    let r = panic_text(|| {
        expect(&top).eq(u128::MAX - 1);
    })
    .expect("must fail");
    assert!(
        r.contains("  top: expected == 340282366920938463463374607431768211454, got 340282366920938463463374607431768211455\n"),
        "{r}"
    );
    expect(&top).eq(u128::MAX).gt(i128::MAX as u128).gt(u128::MAX - 1).one_of([u128::MAX]).none_of([u128::MAX - 1]);
    assert!(
        panic_text(|| {
            expect(&top).none_of([u128::MAX]);
        })
        .is_some()
    );
    // YAML: an integer beyond 64 bits is quoted, and the quoted-integer rule reads it exactly.
    expect(&top).is("'340282366920938463463374607431768211455'").is("{ $gt: '340282366920938463463374607431768211454' }");
    let r = panic_text(|| {
        expect(&top).is("'340282366920938463463374607431768211454'");
    })
    .expect("must fail");
    assert!(
        r.contains("  top: expected '340282366920938463463374607431768211454', got 340282366920938463463374607431768211455\n"),
        "{r}"
    );
    // i128 at both ends, and an integer against a float without rounding.
    expect(&i128::MIN).lt(i128::MIN + 1).is("'-170141183460469231731687303715884105728'");
    expect(&(1u64 << 53 | 1)).ne(9007199254740992.0).gt(9007199254740992.0);
}

#[test]
fn hex_binary_and_separators_read_as_integers() {
    expect(&255u32).is("0xff");
    expect(&5u32).is("0b101");
    expect(&1_000_000u64).is("1_000_000");
    expect(&255u32).is("{ $eq: 0xFF }");
}
