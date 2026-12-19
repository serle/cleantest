//! A type whose order is not its text's. Reported with `Sink::ordered`, a Rust
//! operand of the same type is compared by the type's own `PartialEq`/`PartialOrd`; ordering
//! it against YAML (text) is refused, never a string order.
use std::{cmp, fmt};

use cleantest::{Report, Sink, expect};

use crate::support::panic_text;

/// A release version: ordered by its numeric parts, shown as written.
#[derive(Clone, Debug)]
struct Version(Vec<u32>, String);
fn release(s: &str) -> Version {
    Version(s.split('.').map(|p| p.parse().expect("a number")).collect(), s.to_owned())
}
impl PartialEq for Version {
    fn eq(&self, o: &Self) -> bool {
        self.0 == o.0
    }
}
impl PartialOrd for Version {
    fn partial_cmp(&self, o: &Self) -> Option<cmp::Ordering> {
        self.0.partial_cmp(&o.0)
    }
}
impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.1)
    }
}
impl Report for Version {
    fn report(&self, out: Sink<'_>) {
        out.ordered(self);
    }
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn a_version_orders_by_its_own_partial_ord() {
    let v10 = release("10.0");
    let v9 = release("9.0");
    expect(&v10).gt(release("9.0")).ge(release("9.0")).ne(release("9.0"));
    expect(&v9).lt(release("10.0"));
    expect(&release("0090")).eq(release("90"));
    let r = panic_text(|| {
        expect(&v9).gt(release("10.0"));
    })
    .expect("9.0 > 10.0 fails");
    assert!(r.contains("  v9: expected > '10.0', got 9.0\n"), "{r}");
}

#[test]
#[cfg_attr(miri, ignore = "asserts the source label or the reproduce line, which Miri writes otherwise")]
fn ordering_a_text_report_against_yaml_or_another_type_is_refused() {
    let v10 = release("10.0");
    let r = panic_text(|| {
        expect(&v10).is("{ $gt: '9.0' }");
    })
    .expect("refused");
    assert!(
        r.contains("  v10: $gt cannot order a value reported as text: `Version` reports as text, and the order of its text is not its own; compare it with a value of its own type in Rust (`.gt(v)` uses its `PartialOrd`), or name a custom matcher (`$satisfies`)\n"),
        "{r}"
    );
    // A string operand from Rust is the same refusal: one engine.
    let r2 = panic_text(|| {
        expect(&v10).gt("9.0");
    })
    .expect("refused");
    assert!(r2.contains("  v10: $gt cannot order a value reported as text"), "{r2}");
    // `$is_sorted` over versions is refused too.
    let vs = vec![release("9.0"), release("10.0")];
    let r3 = panic_text(|| {
        expect(&vs).is_sorted();
    })
    .expect("refused");
    assert!(r3.contains("  vs: $is_sorted cannot order a value reported as text: `Version` reports as text"), "{r3}");
    // Equality against YAML text is by the text.
    expect(&v10).is("'10.0'");
}
