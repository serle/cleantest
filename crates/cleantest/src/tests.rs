//! The runner's internals, unit-tested: the path grammar, a scenario's loading and the derived
//! reports.

use cleantest_contract::Report;
use serde::Deserialize;

#[cfg(not(feature = "generate"))]
use crate::FailureKind;
use crate::{
    SutExt as _,
    against::first_diff,
    sut,
    value::{Canon, Seg, of, parse_path},
    verb,
};

#[test]
fn path_grammar() {
    assert_eq!(parse_path("q1.bid").ok(), Some(vec![Seg::Key("q1".into()), Seg::Key("bid".into())]));
    assert_eq!(parse_path("fills[2].price").ok(), Some(vec![Seg::Key("fills".into()), Seg::Index(2), Seg::Key("price".into())]));
    assert_eq!(parse_path("[0]").ok(), Some(vec![Seg::Index(0)]));
    assert_eq!(parse_path("m.\"a b\"").ok(), Some(vec![Seg::Key("m".into()), Seg::Key("a b".into())]));
    assert!(parse_path("a..b").is_err());
    assert!(parse_path("").is_err());
}

/// A type to load scenarios against.
#[derive(Deserialize, Report)]
struct Count {
    n: u32,
}

#[sut]
impl Count {
    #[verb]
    fn add(&mut self, k: u32) {
        self.n += k;
    }
}

/// Without the `generate` feature, a `generate:` file fails its test naming the feature.
/// The `regressions` lane runs this crate's unit tests alone, where the feature is off.
#[cfg(not(feature = "generate"))]
#[test]
fn generate_needs_the_feature() {
    let f = Count::scenario("{ sut: { n: 0 }, generate: { steps: [ { add: 1 } ], len: 0..4 } }").try_run().unwrap_err();
    assert_eq!(f.kind(), FailureKind::Load);
    assert!(f.to_string().contains("generate: needs cleantest's `generate` feature (add it to the dev-dependency"), "{f}");
}

/// `.against` with the feature on or off: the SUT against itself agrees at every step.
#[test]
fn a_type_against_itself_agrees() {
    Count::scenario("{ sut: { n: 0 }, steps: [ { add: 1 }, { add: 2 } ] }").against::<Count>().run();
}

/// Where two values first differ, by the left value's order.
#[test]
fn first_diff_names_the_first_differing_path() {
    let m = |n: i128, l: Vec<Canon>| Canon::Map(vec![(Canon::Str("n".into()), Canon::Int(n)), (Canon::Str("l".into()), Canon::List(l))]);
    let d = first_diff("state", &m(1, vec![Canon::Int(1), Canon::Int(2)]), &m(1, vec![Canon::Int(1)])).unwrap();
    assert_eq!(d.path, "state.l[1]");
    assert_eq!((d.left, d.right), (Some(Canon::Int(2)), None));
    assert!(first_diff("state", &m(1, vec![]), &m(1, vec![])).is_none());
}

/// A type with no `Report`, held by a variant whose field is skipped.
struct NotReport;

/// `#[report(skip)]` on a one-field tuple variant's field reports the variant as `null`, and an
/// arm under a false `#[cfg]` is left out of the generated match with its variant.
#[derive(Report)]
enum Held {
    A(#[report(skip)] NotReport),
    #[cfg(any())]
    B,
}

#[test]
fn a_skipped_tuple_field_and_a_cfg_arm_compile_and_report() {
    assert_eq!(of(&Held::A(NotReport)).to_string(), "{ A: null }");
}
