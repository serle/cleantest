//! Unit tests of the macros' pure helpers.

use std::panic::catch_unwind;

use quote::quote;
use syn::{DeriveInput, ImplItemFn, ItemImpl, Path, parse_str, parse2};

use crate::{
    paths::{Via, traits_path, via},
    pod::pod_impl,
    report::{container, rename_case, report_impl},
    sig::take_verb_mark,
    sut::parts::{capitalised, keys, snake_to_camel},
};

#[test]
fn serde_case_rules() {
    assert_eq!(rename_case("OutOfRange", "snake_case", true), "out_of_range");
    assert_eq!(rename_case("Partition", "snake_case", true), "partition");
    assert_eq!(rename_case("bid_cents", "camelCase", false), "bidCents");
    assert_eq!(rename_case("Full", "SCREAMING-KEBAB-CASE", true), "FULL");
}

/// The derive's output for `input`, as one string of tokens.
fn report_of(input: &str) -> String {
    let input: DeriveInput = parse_str(input).expect("invariant: the test input is a valid item");
    let out = report_impl(&input).expect("the derive accepts the input");
    parse2::<ItemImpl>(out.clone()).expect("the derive writes one impl");
    out.to_string()
}

#[test]
fn report_skips_the_one_field_of_a_tuple_variant() {
    let out = report_of("#[report(crate = ::k)] enum E { A(#[report(skip)] NotReport), B(u8) }");
    assert!(!out.contains("NotReport"), "{out}");
    assert!(out.contains("Self :: A (_)"), "the skipped field binds no name: {out}");
    assert!(out.contains("Report :: report (f0 , out)"), "B still reports its field: {out}");
}

#[test]
fn report_leaves_skipped_fields_out_of_a_tuple() {
    let out = report_of("#[report(crate = ::k)] struct T(u8, #[report(skip)] NotReport, u16);");
    assert!(out.contains("l . item (& self . 0) ; l . item (& self . 2) ;"), "{out}");
    assert!(!out.contains("self . 1"), "{out}");
}

#[test]
fn report_keeps_cfg_on_enum_arms() {
    let out = report_of("#[report(crate = ::k)] enum E { A(#[report(skip)] NotReport), #[cfg(any())] B }");
    assert!(out.contains("# [cfg (any ())] Self :: B"), "{out}");
}

#[test]
fn report_keeps_cfg_on_named_fields() {
    let out = report_of("#[report(crate = ::k)] struct S { a: u8, #[cfg(any())] b: u8 }");
    assert!(out.contains("# [cfg (any ())] m . entry (\"b\""), "{out}");
}

#[test]
fn report_writes_a_unit_struct_as_its_name() {
    assert!(report_of("#[report(crate = ::k)] struct Gone;").contains("out . word (\"Gone\")"));
    assert!(report_of("#[report(crate = ::k)] #[serde(rename = \"gone\")] struct Gone;").contains("out . word (\"gone\")"));
}

/// The derive's error for `input`.
fn pod_error(input: &str) -> Option<String> {
    let input: DeriveInput = parse_str(input).expect("invariant: the test input is a valid item");
    pod_impl(&input).err().map(|e| e.to_string())
}

#[test]
fn pod_accepts_repr_c_with_align_or_packed() {
    assert_eq!(pod_error("#[report(crate = ::k)] #[repr(C, align(8))] struct P { a: u32 }"), None);
    assert_eq!(pod_error("#[report(crate = ::k)] #[repr(C, packed)] struct P { a: u32 }"), None);
    assert_eq!(pod_error("#[report(crate = ::k)] #[repr(align(8))] #[repr(C)] struct P { a: u32 }"), None);
    assert_eq!(pod_error("#[report(crate = ::k)] #[repr(u8)] enum E { A }"), None);
}

#[test]
fn pod_refuses_a_struct_without_repr_c() {
    assert_eq!(
        pod_error("#[report(crate = ::k)] #[repr(align(8))] struct P { a: u32 }").as_deref(),
        Some("PodFields needs #[repr(C)] on a struct")
    );
}

#[test]
fn pod_reports_a_malformed_repr() {
    assert!(pod_error("#[report(crate = ::k)] #[repr(C = 1)] struct P { a: u32 }").is_some());
}

#[test]
fn verb_mark_keeps_every_error() {
    let mut f: ImplItemFn = parse_str("#[verb(x)] #[sut(y)] fn f(&self) {}").expect("invariant: a valid method");
    let Err(e) = take_verb_mark(&mut f.attrs) else { panic!("both attributes are refused") };
    let msgs: Vec<String> = e.into_iter().map(|e| e.to_string()).collect();
    assert_eq!(msgs.len(), 2, "{msgs:?}");
    assert!(msgs[0].starts_with("`#[verb]` takes no arguments"), "{msgs:?}");
    assert!(msgs[1].starts_with("`#[sut(..)]` goes on the impl block"), "{msgs:?}");
}

#[test]
fn capitalised_keeps_a_non_ascii_first_letter_whole() {
    assert_eq!(capitalised("émis"), "Émis");
    assert_eq!(snake_to_camel("read_all"), "ReadAll");
    assert_eq!(rename_case("Émis", "camelCase", true), "émis");
    assert_eq!(rename_case("état_civil", "PascalCase", false), "ÉtatCivil");
}

#[test]
fn sut_keys_report_every_refused_key() {
    let Err(e) = keys(quote!(crate = ::k, colour = 1, clock = c, normalise = n), false, "T") else {
        panic!("three keys are refused")
    };
    let msgs: Vec<String> = e.into_iter().map(|e| e.to_string()).collect();
    assert_eq!(msgs.len(), 3, "{msgs:?}");
    assert!(msgs[0].starts_with("unknown key `colour`"), "{msgs:?}");
    assert!(msgs[1].starts_with("`#[sut(clock = …)]` is not a form"), "{msgs:?}");
    assert!(msgs[2].starts_with("`normalise` is not a key of `#[sut(..)]`"), "{msgs:?}");
}

#[test]
fn report_keys_report_every_refused_key() {
    let input: DeriveInput = parse_str("#[report(crate = ::k, colour, hex)] struct S;").expect("invariant: a valid item");
    let Err(e) = container(&input.attrs) else { panic!("two keys are refused") };
    let msgs: Vec<String> = e.into_iter().map(|e| e.to_string()).collect();
    assert_eq!(msgs.len(), 2, "{msgs:?}");
    assert!(msgs[0].starts_with("unknown key `colour`"), "{msgs:?}");
    assert!(msgs[1].starts_with("`hex` is not a key of `#[report(..)]`"), "{msgs:?}");
}

/// Each entry names the traits through the crate it was imported from, and a panicking
/// expansion leaves the next one on the thread naming them as before.
#[test]
fn the_traits_path_is_the_entrys_crate_and_survives_a_panic() {
    let shown = |p: Path| quote!(#p).to_string();
    assert_eq!(shown(traits_path()), ":: cleantest_contract");
    assert_eq!(via(Via::Cleantest, || shown(traits_path())), ":: cleantest :: __traits");
    let panicked = catch_unwind(|| via(Via::Cleantest, || panic!("an expansion's panic")));
    assert!(panicked.is_err());
    assert_eq!(shown(traits_path()), ":: cleantest_contract");
}
