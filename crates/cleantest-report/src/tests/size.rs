//! The grammar of sizes: both spellings of each unit, and what is refused.

use crate::__private::parse_size;

#[test]
fn both_spellings_of_a_unit_are_one_size() {
    for (short, long, want) in [
        ("4k", "4KiB", 4 << 10),
        ("2m", "2MiB", 2 << 20),
        ("8g", "8GiB", 8 << 30),
        ("1t", "1TiB", 1 << 40),
        ("512", " 512 ", 512),
        ("0m", "0MiB", 0),
    ] {
        assert_eq!((parse_size(short), parse_size(long)), (Some(want), Some(want)), "{short} {long}");
    }
}

#[test]
fn every_other_spelling_is_refused() {
    for text in [
        "", "k", "MiB", "4K", "4M", "4G", "4T", "4kB", "4KB", "4MB", "4GB", "512B", "4 k", "4 GiB", "1.5g", "-1", "+4k", "1PiB", "4gib",
    ] {
        assert_eq!(parse_size(text), None, "{text}");
    }
}

#[test]
fn a_size_past_u64_max_is_refused_not_wrapped() {
    assert_eq!(parse_size("16777216t"), None);
    assert_eq!(parse_size("18446744073709551616"), None);
    assert_eq!(parse_size("18446744073709551615"), Some(u64::MAX));
    assert_eq!(parse_size("16777215TiB"), Some(16_777_215 << 40));
}
