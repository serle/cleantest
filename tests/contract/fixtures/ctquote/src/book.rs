//! What a consumer of libctquote writes: its table of entries, and a book over it.
//!
//! The table is resolved through a world's loader, so the same code runs over the real library
//! (`Host`) and over the fakes (a test world declaring `libctquote.so.1`): nothing here asks
//! which.

use core::{
    ffi::{CStr, c_int, c_void},
    ptr::NonNull,
};
use std::io;

use thiserror::Error;
use worldports::{Library, LoadFailure, LoadFlags, Loader as _, World};

use crate::quote::{Symbol as _, cq_book, cq_close, cq_count, cq_mid, cq_open, cq_post, cq_reset, cq_version};

/// The oldest library version this crate binds.
pub const OLDEST: c_int = 3;

/// Why libctquote could not be used.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum QuoteError {
    /// The loader did not load the library.
    #[error(transparent)]
    NotLoaded(#[from] LoadFailure),
    /// The library has no symbol for an entry a table binds.
    #[error("`{table}` binds `{entry}`, and the libctquote loaded has no such symbol")]
    Missing {
        /// The table.
        table: &'static str,
        /// The entry.
        entry: &'static str,
    },
    /// The library is older than [`OLDEST`].
    #[error("libctquote is version {found}; this crate needs {OLDEST} or later")]
    TooOld {
        /// The version it reports.
        found: c_int,
    },
    /// An entry failed.
    #[error("{entry}: {source}")]
    Call {
        /// The entry.
        entry: &'static str,
        /// The library's code, as an OS error.
        source: io::Error,
    },
}

/// One entry resolved from `lib`, typed by its catalogue row.
fn resolve<W: World, T>(w: &W, lib: Library, table: &'static str, name: &'static CStr, typed: unsafe fn(NonNull<c_void>) -> T) -> Result<T, QuoteError> {
    let at = w.loader().symbol(lib, name).ok_or_else(|| QuoteError::Missing {
        table,
        entry: name.to_str().unwrap_or("?"),
    })?;
    // SAFETY: `at` is `name` in libctquote, a function of the signature its catalogue row (and
    // `ctquote.h`) gives, which is `T`'s.
    Ok(unsafe { typed(at) })
}

/// Loads `file` through `w`'s loader.
///
/// # Safety
///
/// As [`Quotes::load_from`]: `file` names a build of libctquote.
unsafe fn load<W: World>(w: &W, file: &CStr) -> Result<Library, QuoteError> {
    // SAFETY: the caller's `file` is a build of libctquote, which is made to be loaded at run
    // time (`c/ctquote.c`): no initialisers, no destructors, no thread-local storage and no
    // dependency beyond libc, loaded `LOCAL`, so it interposes on nothing. Every symbol taken from
    // it is used at its row's type (`resolve`).
    Ok(unsafe { w.loader().open(file, LoadFlags::standard()) }?)
}

/// libctquote's entries this crate binds, resolved.
#[derive(Clone, Copy)]
pub struct Quotes {
    open: cq_open,
    post: cq_post,
    mid: cq_mid,
    count: cq_count,
    close: cq_close,
    version: c_int,
}

impl Quotes {
    /// The library's soname.
    pub const SONAME: &CStr = c"libctquote.so.1";

    /// Loads libctquote by its soname through `w`'s loader and resolves the table.
    ///
    /// # Errors
    ///
    /// [`QuoteError`] when the library does not load, lacks an entry, or is older than [`OLDEST`].
    pub fn load<W: World>(w: &W) -> Result<Self, QuoteError> {
        // SAFETY: the soname names libctquote, as a linked library's soname names it: a test
        // world serves its fakes, and `Host` the installed library.
        unsafe { Self::load_from(w, Self::SONAME) }
    }

    /// As [`load`](Self::load), from `file`: the soname, or a path to the library.
    ///
    /// # Errors
    ///
    /// As [`load`](Self::load).
    ///
    /// # Safety
    ///
    /// `file` must name a build of libctquote (its soname, or a path such as
    /// [`BUILT_LIBRARY`](crate::BUILT_LIBRARY)). Loading another object runs whatever
    /// initialisers it has, and its symbols of these names are called at libctquote's signatures.
    pub unsafe fn load_from<W: World>(w: &W, file: &CStr) -> Result<Self, QuoteError> {
        // SAFETY: the caller names a build of libctquote, as this function's contract asks.
        let lib = unsafe { load(w, file) }?;
        let t = "Quotes";
        let version = resolve(w, lib, t, c"cq_version", cq_version::from_addr)?;
        // SAFETY: `cq_version` takes no argument and has no precondition (`ctquote.h`).
        let found = unsafe { version() };
        if found < OLDEST {
            return Err(QuoteError::TooOld { found });
        }
        Ok(Self {
            open: resolve(w, lib, t, c"cq_open", cq_open::from_addr)?,
            post: resolve(w, lib, t, c"cq_post", cq_post::from_addr)?,
            mid: resolve(w, lib, t, c"cq_mid", cq_mid::from_addr)?,
            count: resolve(w, lib, t, c"cq_count", cq_count::from_addr)?,
            close: resolve(w, lib, t, c"cq_close", cq_close::from_addr)?,
            version: found,
        })
    }

    /// The version the library reports.
    #[must_use]
    pub const fn version(&self) -> c_int {
        self.version
    }

    /// A new, empty book named `name`.
    ///
    /// # Errors
    ///
    /// [`QuoteError::Call`] with the library's errno when it cannot make one.
    pub fn book(&self, name: &CStr) -> Result<Book<'_>, QuoteError> {
        // SAFETY: `name` is a valid NUL-terminated string for the call (`ctquote.h`).
        let raw = unsafe { (self.open)(name.as_ptr()) };
        NonNull::new(raw).map(|raw| Book { q: self, raw }).ok_or_else(|| QuoteError::Call {
            entry: "cq_open",
            source: io::Error::last_os_error(),
        })
    }
}

/// A table that also binds `cq_reset`, which the fixture's simulated driver leaves unfaked: what
/// a consumer binding an entry with no fake meets.
#[derive(Clone, Copy)]
pub struct Admin {
    /// The entry.
    pub reset: cq_reset,
}

impl Admin {
    /// Loads libctquote through `w`'s loader and resolves `cq_reset`.
    ///
    /// # Errors
    ///
    /// [`QuoteError`] when the library does not load or has no `cq_reset`.
    pub fn load<W: World>(w: &W) -> Result<Self, QuoteError> {
        // SAFETY: the soname names libctquote, as in `Quotes::load`.
        let lib = unsafe { load(w, Quotes::SONAME) }?;
        Ok(Self {
            reset: resolve(w, lib, "Admin", c"cq_reset", cq_reset::from_addr)?,
        })
    }
}

/// One quote book: the best bid and ask per strike, in cents.
pub struct Book<'q> {
    q: &'q Quotes,
    raw: NonNull<cq_book>,
}

impl Book<'_> {
    /// Posts a strike's bid and ask.
    ///
    /// # Errors
    ///
    /// [`QuoteError::Call`]: `EAGAIN` when the book is full and the strike is new, `EINVAL` when
    /// `bid > ask`.
    pub fn post(&mut self, strike: i64, bid: i64, ask: i64) -> Result<(), QuoteError> {
        // SAFETY: `raw` is a live book from `cq_open`, held only by `self`.
        match unsafe { (self.q.post)(self.raw.as_ptr(), strike, bid, ask) } {
            0 => Ok(()),
            code => Err(QuoteError::Call {
                entry: "cq_post",
                source: io::Error::from_raw_os_error(code),
            }),
        }
    }

    /// The strike's mid price, or `None` when the book holds no quote for it.
    ///
    /// # Errors
    ///
    /// [`QuoteError::Call`] for any failure but the absence.
    pub fn mid(&self, strike: i64) -> Result<Option<i64>, QuoteError> {
        let mut mid = 0;
        // SAFETY: `raw` is a live book, and `mid` a valid `i64` for one write.
        match unsafe { (self.q.mid)(self.raw.as_ptr(), strike, &raw mut mid) } {
            0 => Ok(Some(mid)),
            r if r == -libc::ENOENT => Ok(None),
            r => Err(QuoteError::Call {
                entry: "cq_mid",
                source: io::Error::from_raw_os_error(-r),
            }),
        }
    }

    /// The number of strikes the book holds.
    #[must_use]
    pub fn len(&self) -> usize {
        // SAFETY: `raw` is a live book.
        usize::try_from(unsafe { (self.q.count)(self.raw.as_ptr()) }).unwrap_or(0)
    }

    /// Whether the book holds no strike.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Drop for Book<'_> {
    fn drop(&mut self) {
        // SAFETY: `raw` is a live book from `cq_open`, freed once, here.
        unsafe { (self.q.close)(self.raw.as_ptr()) };
    }
}
