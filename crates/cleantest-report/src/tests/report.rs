//! What the standard types write into a sink.

use core::{cell::RefCell, time::Duration};
use std::{format, vec::Vec};

use worldports::{Timestamp, WallTime};

use super::events;

#[test]
fn scalars_write_one_event() {
    assert_eq!(events(&7u8), ["Uint(7)"]);
    assert_eq!(events(&-3i64), ["Int(-3)"]);
    assert_eq!(events(&usize::MAX), [format!("Uint({})", usize::MAX)]);
    assert_eq!(events(&true), ["Bool(true)"]);
    assert_eq!(events(&1.5f32), ["Float(1.5)"]);
    assert_eq!(events("SPX"), ["Str(\"SPX\")"]);
    assert_eq!(events(&()), ["Null"]);
}

#[test]
fn an_option_keeps_some_apart_from_none() {
    assert_eq!(events(&None::<u32>), ["Null"]);
    assert_eq!(events(&Some(4u32)), ["Uint(4)"]);
    // `Some(())` would read as `None` without its marker.
    assert_eq!(events(&Some(())), ["MapStart", "Str(\"Some\")", "Null", "MapEnd"]);
    assert_eq!(events(&Some(None::<u8>)), ["MapStart", "Str(\"Some\")", "Null", "MapEnd"]);
}

#[test]
fn a_result_is_a_one_key_map() {
    assert_eq!(events(&Ok::<u8, u8>(1)), ["MapStart", "Str(\"Ok\")", "Uint(1)", "MapEnd"]);
    assert_eq!(events(&Err::<u8, &str>("late")), ["MapStart", "Str(\"Err\")", "Str(\"late\")", "MapEnd"]);
}

#[test]
fn sequences_and_tuples_are_lists() {
    assert_eq!(events(&[1u8, 2]), ["ListStart", "Uint(1)", "Uint(2)", "ListEnd"]);
    assert_eq!(events(&(1u8, "a")), ["ListStart", "Uint(1)", "Str(\"a\")", "ListEnd"]);
    let empty: [u8; 0] = [];
    assert_eq!(events(&empty), ["ListStart", "ListEnd"]);
}

#[test]
fn a_mutably_borrowed_refcell_reports_a_word_instead_of_panicking() {
    let c = RefCell::new(5u8);
    assert_eq!(events(&c), ["Uint(5)"]);
    let _g = c.borrow_mut();
    let e: Vec<_> = events(&c);
    assert_eq!(e.len(), 1);
    assert!(e[0].contains("borrowed"), "{e:?}");
}

#[test]
fn a_timestamp_reports_its_rfc3339_text() {
    let t = WallTime::parse_rfc3339("2026-12-04T16:00:00Z").unwrap();
    assert_eq!(events(&t), ["Str(\"2026-12-04T16:00:00.000000000Z\")"]);
    assert_eq!(events(&(Timestamp::ZERO + Duration::from_millis(12_500))), ["Str(\"t+12.5s\")"]);
}
