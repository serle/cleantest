//! `#[derive(Report)]` and `#[derive(PodFields)]` as a user writes them, and the events each value
//! writes into a sink.

use cleantest_contract::{Event, PodFields, PodLayout, Report, Sink};
use serde::Serialize;
use zerocopy::{Immutable, IntoBytes, KnownLayout, TryFromBytes};

/// The events `v` writes, each as its `Debug` text.
fn events(v: &impl Report) -> Vec<String> {
    let mut out = Vec::new();
    v.report(Sink::new(&mut |e: Event<'_>| out.push(format!("{e:?}"))));
    out
}

#[derive(Report)]
struct Quote {
    bid: u32,
    ask: u32,
    #[report(skip)]
    _cache: Vec<u8>,
}

#[derive(Report)]
struct Strike(u32);

#[derive(Report)]
struct Spread(u32, u32);

#[derive(Report)]
enum Order {
    Flat,
    Limit { strike: u32, qty: i32 },
    Market(i32),
}

#[derive(Report)]
struct Book<T> {
    best: Option<T>,
}

#[derive(Serialize, Report)]
#[report(serde)]
struct ViaSerde {
    symbol: &'static str,
    expiry_days: u16,
}

#[test]
fn a_struct_reports_its_fields_in_order_and_skips_a_marked_one() {
    let q = Quote {
        bid: 1240,
        ask: 1245,
        _cache: vec![1],
    };
    assert_eq!(events(&q), ["MapStart", "Str(\"bid\")", "Uint(1240)", "Str(\"ask\")", "Uint(1245)", "MapEnd"]);
}

#[test]
fn a_newtype_is_its_field_and_a_tuple_struct_a_list() {
    assert_eq!(events(&Strike(5100)), ["Uint(5100)"]);
    assert_eq!(events(&Spread(5100, 5200)), ["ListStart", "Uint(5100)", "Uint(5200)", "ListEnd"]);
}

#[test]
fn an_enum_reports_a_word_or_a_one_key_map() {
    assert_eq!(events(&Order::Flat), ["Word(\"Flat\")"]);
    assert_eq!(events(&Order::Market(-2)), ["MapStart", "Str(\"Market\")", "Int(-2)", "MapEnd"]);
    assert_eq!(
        events(&Order::Limit { strike: 5100, qty: 3 }),
        ["MapStart", "Str(\"Limit\")", "MapStart", "Str(\"strike\")", "Uint(5100)", "Str(\"qty\")", "Int(3)", "MapEnd", "MapEnd"]
    );
}

#[test]
fn a_generic_struct_reports_through_its_parameter() {
    assert_eq!(events(&Book { best: Some(Strike(5100)) }), ["MapStart", "Str(\"best\")", "Uint(5100)", "MapEnd"]);
    assert_eq!(events(&Book::<Strike> { best: None }), ["MapStart", "Str(\"best\")", "Null", "MapEnd"]);
}

#[test]
fn report_serde_writes_through_serialize() {
    let v = ViaSerde { symbol: "SPX", expiry_days: 30 };
    assert_eq!(events(&v), ["MapStart", "Str(\"symbol\")", "Str(\"SPX\")", "Str(\"expiry_days\")", "Uint(30)", "MapEnd"]);
}

/// A wire header: a Pod struct with a reserved field.
#[repr(C)]
#[derive(TryFromBytes, IntoBytes, KnownLayout, Immutable, PodFields)]
struct Header {
    len: u32,
    kind: u16,
    _reserved: u16,
}

#[repr(u8)]
#[derive(Clone, Copy, TryFromBytes, IntoBytes, KnownLayout, Immutable, PodFields)]
enum Side {
    Bid = 1,
    Ask = 2,
}

#[test]
fn a_pod_struct_writes_its_bytes_and_its_layout() {
    let h = Header { len: 64, kind: 3, _reserved: 0 };
    let PodLayout::Struct(fields) = Header::POD_LAYOUT else { panic!("a struct's layout") };
    let names: Vec<_> = fields.iter().map(|f| (f.name, f.offset)).collect();
    assert_eq!(names, [("len", 0), ("kind", 4), ("_reserved", 6)]);
    assert!(matches!(fields[2].layout, PodLayout::Reserved(2)));
    let mut seen = Vec::new();
    h.report(Sink::new(&mut |e: Event<'_>| {
        if let Event::Pod { bytes, type_name, .. } = e {
            seen.push((bytes.to_vec(), type_name.rsplit("::").next().unwrap_or_default().to_owned()));
        }
    }));
    assert_eq!(seen, [(vec![64, 0, 0, 0, 3, 0, 0, 0], "Header".to_owned())]);
}

#[test]
fn a_pod_enum_lists_its_variants() {
    let PodLayout::Enum { size, variants } = Side::POD_LAYOUT else { panic!("an enum's layout") };
    assert_eq!(size, 1);
    assert_eq!(variants, &[("Bid", 1), ("Ask", 2)]);
    let _ = (Side::Bid, Side::Ask);
}
