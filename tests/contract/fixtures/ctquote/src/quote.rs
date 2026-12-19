//! libctquote's catalogue: one entry per function of `c/ctquote.h`, with its C signature, how it
//! says it failed and the codes it fails with, as the header's comments say.
//!
//! ```text
//!  cq_open     the C signature, as a consumer's table holds the symbol
//!  Open        the entry: `quote.cq_open`, null with `errno`, ENOMEM or EINVAL
//!  CALLS       the table of the entries, which says they are in `libctquote.so.1`
//! ```

use core::{
    ffi::{c_char, c_int, c_void},
    num::NonZeroI32,
    ptr::NonNull,
};

use libc::{EAGAIN, EINVAL, ENOENT, ENOMEM};
use worldports::{ByCode, CannotFail, Code, NegatedErrno, NullErrno};

/// `struct cq_book`: opaque, only ever behind a pointer.
#[repr(C)]
pub struct cq_book {
    _opaque: [u8; 0],
}

/// A symbol of libctquote, as the C function its header declares.
pub trait Symbol: Sized {
    /// The function at `at`.
    ///
    /// # Safety
    ///
    /// `at` is the address of a function of this C signature.
    unsafe fn from_addr(at: NonNull<c_void>) -> Self;
}

const fn code(name: &'static str, errno: c_int) -> Code {
    match NonZeroI32::new(errno) {
        Some(code) => (name, code),
        None => panic!("an errno is not zero"),
    }
}

/// One function of the header: its C signature under its C name, and its entry.
macro_rules! entry {
    ($(#[$doc:meta])* $symbol:ident, $entry:ident, $name:literal, fn($($arg:ty),*) $(-> $ret:ty)?, $returned:ty, $fails:ty, [$($code:ident),*]) => {
        $(#[$doc])*
        #[expect(non_camel_case_types, reason = "the C function's own name")]
        pub type $symbol = unsafe extern "C" fn($($arg),*) $(-> $ret)?;
        impl Symbol for $symbol {
            unsafe fn from_addr(at: NonNull<c_void>) -> Self {
                // SAFETY: the caller's `at` is the address of a function of this signature, and
                // a function pointer and a data pointer have one size and layout on Linux.
                unsafe { core::mem::transmute::<*mut c_void, Self>(at.as_ptr()) }
            }
        }
        $(#[$doc])*
        #[derive(Debug)]
        pub enum $entry {}
        impl worldports::Call for $entry {
            const ENTRY: &'static str = $name;
        }
        impl worldports::LibraryCall for $entry {
            type Handle = ();
            type Returned = $returned;
            type Fails = $fails;
            const CODES: &'static [Code] = &[$(code(stringify!($code), $code)),*];
            const MAY_WAIT: bool = false;
            const MOVES_OWNERSHIP: bool = false;
        }
    };
}

entry!(
    /// `cq_version`: the library's version. It cannot fail.
    cq_version,
    Version,
    "quote.cq_version",
    fn() -> c_int,
    c_int,
    CannotFail,
    []
);
entry!(
    /// `cq_open`: a new, empty book; null with `errno` when memory runs out or `name` is null.
    cq_open,
    Open,
    "quote.cq_open",
    fn(*const c_char) -> *mut cq_book,
    *mut cq_book,
    NullErrno,
    [ENOMEM, EINVAL]
);
entry!(
    /// `cq_post`: posts a strike's quote; it returns its code.
    cq_post,
    Post,
    "quote.cq_post",
    fn(*mut cq_book, i64, i64, i64) -> c_int,
    c_int,
    ByCode,
    [EAGAIN, EINVAL]
);
entry!(
    /// `cq_mid`: a strike's mid price; it returns its code negated.
    cq_mid,
    Mid,
    "quote.cq_mid",
    fn(*const cq_book, i64, *mut i64) -> c_int,
    c_int,
    NegatedErrno,
    [ENOENT, EINVAL]
);
entry!(
    /// `cq_count`: the strikes a book holds. It cannot fail.
    cq_count,
    Count,
    "quote.cq_count",
    fn(*const cq_book) -> c_int,
    c_int,
    CannotFail,
    []
);
entry!(
    /// `cq_reset`: empties a book; it returns its code. The simulated library has no fake of it.
    cq_reset,
    Reset,
    "quote.cq_reset",
    fn(*mut cq_book) -> c_int,
    c_int,
    ByCode,
    [EINVAL]
);
entry!(
    /// `cq_close`: closes a book. It cannot fail.
    cq_close,
    Close,
    "quote.cq_close",
    fn(*mut cq_book),
    (),
    CannotFail,
    []
);

worldports::library_calls! {
    "libctquote.so.1": [Version, Open, Post, Mid, Count, Reset, Close],
}

/// The table of libctquote's entries.
pub use library_calls::TABLE as CALLS;
