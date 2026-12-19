//! The last unsynced write of each file, recorded beside its durable image when the machine
//! declares `crash: { torn: true }`, so a crash can keep a prefix of it: the write that was in
//! flight at the power loss.
//!
//! - **`last`**: the span of the file's last write through the world that no durability point
//!   covers yet, and its number among the file's writes this boot.
//! - **`writes`**: how many writes the file has taken this boot, which numbers the next.
//!
//! A sync of the whole file ends the record, as does an `msync` over the write's whole span; a
//! truncate cuts it back.

use core::ops::Range;
use std::{format, fs, io, path::Path};

const LAST: &str = "last";
const WRITES: &str = "writes";

/// A file's last unsynced write: its span, and its number among the file's writes this boot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct LastWrite {
    pub(super) span: Range<u64>,
    pub(super) nth: u64,
}

/// The last unsynced write recorded in `rec`, if one is.
pub(super) fn last_write(rec: &Path) -> Option<LastWrite> {
    let text = fs::read_to_string(rec.join(LAST)).ok()?;
    let mut f = text.split_whitespace().map(str::parse::<u64>);
    let (Some(Ok(start)), Some(Ok(end)), Some(Ok(nth))) = (f.next(), f.next(), f.next()) else {
        return None;
    };
    Some(LastWrite { span: start..end, nth })
}

fn put(rec: &Path, w: &LastWrite) -> io::Result<()> {
    let aside = rec.join("last.aside");
    fs::write(&aside, format!("{} {} {}", w.span.start, w.span.end, w.nth))?;
    fs::rename(aside, rec.join(LAST))
}

fn forget(rec: &Path) -> io::Result<()> {
    match fs::remove_file(rec.join(LAST)) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

/// Records a write over `span` as the last one of the file recorded in `rec`.
pub(super) fn record_write(rec: &Path, span: &Range<u64>) -> io::Result<()> {
    let nth = fs::read_to_string(rec.join(WRITES)).ok().and_then(|t| t.trim().parse::<u64>().ok()).unwrap_or(0);
    fs::write(rec.join(WRITES), format!("{}", nth + 1))?;
    put(rec, &LastWrite { span: span.clone(), nth })
}

/// A durability point over `range` of the file recorded in `rec` (the whole file when `None`):
/// a last write it covers is no longer unsynced.
pub(super) fn synced(rec: &Path, range: Option<&Range<u64>>) -> io::Result<()> {
    match (range, last_write(rec)) {
        (Some(r), Some(w)) if r.start > w.span.start || r.end < w.span.end => Ok(()),
        _ => forget(rec),
    }
}

/// A truncate to `len` of the file recorded in `rec`: the part of its last write past `len` is
/// gone.
pub(super) fn truncated(rec: &Path, len: u64) -> io::Result<()> {
    match last_write(rec) {
        Some(w) if w.span.start >= len => forget(rec),
        Some(w) if w.span.end > len => put(rec, &LastWrite { span: w.span.start..len, nth: w.nth }),
        _ => Ok(()),
    }
}
