//! One fake for each simulated function of libctquote: each answers from its world, through the
//! handle it is given.

use core::{
    ffi::{CStr, c_char, c_int},
    num::NonZeroI32,
    ptr,
};
use std::collections::BTreeMap;

use cleantest_sim::provider::{Provider, fake};
use libc::{EAGAIN, EINVAL, ENOENT, ENOMEM};

use super::QuoteKeys;
use crate::quote::{self as q, cq_book};

/// The library's capacity, as `ctquote.h` defines it.
const CAPACITY: usize = 8;

/// The books a world's heap holds open at once: the next `cq_open` fails as `calloc` does when
/// the process runs out of memory.
pub const HEAP_BOOKS: usize = 64;

/// The books open in one world, by handle.
#[derive(Clone, Debug, Default)]
struct Books {
    next: usize,
    open: BTreeMap<usize, Vec<(i64, i64, i64)>>,
}

/// A book's handle as the opaque pointer the caller holds: never dereferenced.
fn handle(id: usize) -> *mut cq_book {
    ptr::without_provenance_mut(id * 16)
}

/// The book id a handle names.
fn id(book: *const cq_book) -> usize {
    book.addr() / 16
}

fn code(errno: c_int) -> NonZeroI32 {
    NonZeroI32::new(errno).unwrap_or(NonZeroI32::MIN)
}

/// The version the scenario gives, else 3.
#[fake(entry = q::Version)]
pub extern "C" fn cq_version(e: &Provider<'_>) -> c_int {
    e.keys::<QuoteKeys>().version.unwrap_or(3)
}

/// A new, empty book: a misuse when `name` is null, `ENOMEM` (in `errno`) when the world's heap
/// holds [`HEAP_BOOKS`] open books.
///
/// # Safety
///
/// `name` is null or a valid NUL-terminated string.
#[fake(entry = q::Open)]
pub unsafe extern "C" fn cq_open(e: &Provider<'_>, name: *const c_char) -> Result<*mut cq_book, NonZeroI32> {
    if name.is_null() {
        e.fail("misuse of cq_open: name is null");
        return Err(code(EINVAL));
    }
    // SAFETY: non-null, and by the function's contract a valid NUL-terminated string.
    let _name = unsafe { CStr::from_ptr(name) };
    e.state(|b: &mut Books| {
        if b.open.len() == HEAP_BOOKS {
            return Err(code(ENOMEM));
        }
        b.next += 1;
        b.open.insert(b.next, Vec::new());
        Ok(handle(b.next))
    })
}

/// Posts a strike: a misuse when `bid > ask` or the book is not open, `EAGAIN` when a new
/// strike finds the book full.
#[fake(entry = q::Post)]
pub extern "C" fn cq_post(e: &Provider<'_>, book: *mut cq_book, strike: i64, bid: i64, ask: i64) -> Result<c_int, NonZeroI32> {
    if bid > ask {
        e.fail("misuse of cq_post: bid above ask");
        return Err(code(EINVAL));
    }
    let posted = e.state(|b: &mut Books| {
        let quotes = b.open.get_mut(&id(book))?;
        if let Some(q) = quotes.iter_mut().find(|(s, _, _)| *s == strike) {
            *q = (strike, bid, ask);
        } else if quotes.len() == CAPACITY {
            return Some(Err(code(EAGAIN)));
        } else {
            quotes.push((strike, bid, ask));
        }
        Some(Ok(0))
    });
    posted.unwrap_or_else(|| {
        e.fail("misuse of cq_post: book is not an open book");
        Err(code(EINVAL))
    })
}

/// A strike's mid price: `ENOENT` (negated) when the book holds no quote for it.
///
/// # Safety
///
/// `mid` is null or valid for one write.
#[fake(entry = q::Mid)]
pub unsafe extern "C" fn cq_mid(e: &Provider<'_>, book: *const cq_book, strike: i64, mid: *mut i64) -> Result<c_int, NonZeroI32> {
    if mid.is_null() {
        e.fail("misuse of cq_mid: mid is null");
        return Err(code(EINVAL));
    }
    let found = e.state(|b: &mut Books| b.open.get(&id(book)).map(|qs| qs.iter().find(|(s, _, _)| *s == strike).map(|(_, b, a)| (b + a) / 2)));
    match found {
        None => {
            e.fail("misuse of cq_mid: book is not an open book");
            Err(code(EINVAL))
        }
        Some(None) => Err(code(ENOENT)),
        Some(Some(m)) => {
            // SAFETY: non-null, and by the function's contract valid for one write.
            unsafe { mid.write(m) };
            Ok(0)
        }
    }
}

/// The strikes an open book holds.
#[fake(entry = q::Count)]
pub extern "C" fn cq_count(e: &Provider<'_>, book: *const cq_book) -> c_int {
    match e.state(|b: &mut Books| b.open.get(&id(book)).map(Vec::len)) {
        Some(n) => c_int::try_from(n).unwrap_or(c_int::MAX),
        None => {
            e.fail("misuse of cq_count: book is not an open book");
            0
        }
    }
}

/// Closes an open book; a second close is a misuse.
#[fake(entry = q::Close)]
pub extern "C" fn cq_close(e: &Provider<'_>, book: *mut cq_book) {
    if e.state(|b: &mut Books| b.open.remove(&id(book))).is_none() {
        e.fail("misuse of cq_close: book is not an open book: closed twice, or never opened");
    }
}
