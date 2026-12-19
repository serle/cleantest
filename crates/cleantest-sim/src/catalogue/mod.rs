//! The OS catalogue: one row per method a SUT calls on a part or on a resource a part returns,
//! each documented error condition classified as *environmental* (the world can cause it in a
//! correct program: a test arms it), *misuse* (a bug in the caller: `EBADF`, `EFAULT`, most
//! `EINVAL`s) or *excluded* with a reason. A bare `ERRNO` in a row's environmental list
//! classifies every condition documenting that errno; `ERRNO/n` is the n-th, in the page's order.
//! `fail:` accepts an errno with at least one environmental condition. A condition that depends
//! on the call's arguments (`flock`'s `EWOULDBLOCK` only with `LOCK_NB`) is checked against each
//! call's arguments when the fault fires.
//!
//! The rows are written with `catalogue!`, the macro anyone writes a catalogue with; they cover
//! the `fs`, `shm`, `os`, `net`, `signals` and `random` parts. A test build only: the rows compile through `__sim!`.

pub mod errno;
mod os;
mod row;

use std::{format, string::String, vec::Vec};

use self::errno::ERRNOS;
pub use self::row::{Class, Cond, Need, Row};

/// The parts a fault can reach.
pub(crate) const PARTS: &[&str] = &["fs", "shm", "os", "net", "signals", "processes", "random"];

/// Every row, by family.
const FAMILIES: &[&[Row]] = &[
    os::FILES,
    os::LOCKS,
    os::SHM,
    os::MEMORY,
    os::DESCRIPTORS,
    os::PROCESS,
    os::WAIT,
    os::SIGNALS,
    os::PROCESSES,
    os::SOCKETS,
    os::DATAGRAMS,
    os::DEVICES,
    os::RING,
];

/// Returns every row of the OS catalogue, in family order: what the contract tests read.
pub fn rows() -> impl Iterator<Item = &'static Row> {
    FAMILIES.iter().flat_map(|f| f.iter())
}

/// The row of `entry` (`fs.sync_all`), if it is one.
pub(crate) fn row(entry: &str) -> Option<&'static Row> {
    FAMILIES.iter().flat_map(|f| f.iter()).find(|r| r.entry == entry)
}

/// Why `fail:` may not give an errno on an entry.
#[derive(Clone, Debug)]
pub(crate) enum ArmRefusal {
    /// The row has no environmental condition of the errno: the row, and its classified
    /// conditions of the errno.
    NotReturned(&'static Row, Vec<&'static Cond>),
}

/// The row's spelling of `errno` on `entry` when it has an environmental condition there.
///
/// # Errors
/// [`ArmRefusal`], carrying the row and its misuse or excluded conditions of the errno.
pub(crate) fn armable(entry: &str, errno: i32) -> Result<&'static str, ArmRefusal> {
    let Some(row) = row(entry) else {
        return Ok(ERRNOS.iter().find(|(_, v)| *v == errno).map_or("", |(n, _)| *n));
    };
    if let Some(c) = row.conds.iter().find(|c| c.class == Class::Environmental && c.errno == errno) {
        return Ok(c.errno_name());
    }
    let classified = row.conds.iter().filter(|c| c.class != Class::Environmental && c.errno == errno).collect();
    Err(ArmRefusal::NotReturned(row, classified))
}

/// What a fault giving `errno` on `entry` needs of the call's arguments, if anything.
pub(crate) fn need(entry: &str, errno: i32) -> Option<Need> {
    row(entry)?.needs.iter().find(|(e, _)| *e == errno).map(|(_, n)| *n)
}

/// The entries of `part`, without the part's name (`sync_all`, `file.read`).
pub(crate) fn entries(part: &str) -> Vec<&'static str> {
    FAMILIES
        .iter()
        .flat_map(|f| f.iter())
        .filter_map(|r| r.entry.strip_prefix(part).and_then(|r| r.strip_prefix('.')))
        .collect()
}

/// Returns why `errno` cannot be armed on `entry`, naming the row's armable errnos.
pub(crate) fn refusal(entry: &str, errno: &str, why: ArmRefusal) -> String {
    let call = entry.split_once('.').map_or(entry, |(_, c)| c);
    let ArmRefusal::NotReturned(row, classified) = why;
    let mut armable: Vec<&str> = row.conds.iter().filter(|c| c.class == Class::Environmental).map(Cond::errno_name).collect();
    armable.dedup();
    let armable = armable.join(", ");
    if classified.is_empty() {
        return format!("{errno} is not an error {call} returns to a correct program; it returns: {armable}");
    }
    let each: Vec<String> = classified
        .iter()
        .map(|c| match c.class {
            Class::Misuse => format!("{} ({}) is a misuse, a bug in the caller", c.code, c.what),
            Class::Excluded(why) => format!("{} ({}) is excluded ({why})", c.code, c.what),
            Class::Environmental => String::new(),
        })
        .collect();
    format!("{errno} has no condition {call} returns to a correct program: {}; it returns: {armable}", each.join("; "))
}
