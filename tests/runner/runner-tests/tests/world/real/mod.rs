//! Scheduled tests over real libraries, on the machine's clock: SQLite, and a C library with a
//! lock and a thread of its own (`guest.c`), compiled by the test.

#![expect(clippy::multiple_unsafe_ops_per_block, reason = "tables of one library's functions, under one condition")]

mod door;
mod guest;
mod sqlite;

use core::{
    ffi::{CStr, c_int, c_void},
    num::NonZeroI32,
};
use std::{
    ffi::CString,
    fs,
    path::Path,
    process::{self, Command},
    sync::OnceLock,
};

use cleantest::RealClockWorld;
use worldports::{ByCode, Call, Code, LibraryCall, LoadFlags, prelude::*};

pub(crate) type Fn1 = unsafe extern "C" fn(*mut c_void);

const AGAIN: NonZeroI32 = NonZeroI32::new(libc::EAGAIN).expect("not zero");

macro_rules! entries {
    ($($entry:ident = $name:literal, waits: $waits:literal;)*) => {$(
        pub(crate) struct $entry;
        impl Call for $entry {
            const ENTRY: &'static str = $name;
        }
        impl LibraryCall for $entry {
            type Handle = ();
            type Returned = c_int;
            type Fails = ByCode;
            const CODES: &'static [Code] = &[("EAGAIN", AGAIN)];
            const MAY_WAIT: bool = $waits;
            const MOVES_OWNERSHIP: bool = false;
        }
    )*};
}

entries! {
    Step = "guest.cg_step", waits: false;
    Later = "guest.cg_later", waits: false;
    Wait = "guest.cg_wait", waits: true;
}

worldports::library_calls! { "libctguest.so.1": [Step, Later, Wait] }

/// Compiles `guest.c` once for this process, and returns the library's path.
pub(crate) fn guest_library() -> &'static str {
    static PATH: OnceLock<String> = OnceLock::new();
    PATH.get_or_init(|| {
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR"));
        let (made, path) = (dir.join(format!("libctguest.{}.so", process::id())), dir.join("libctguest.so.1"));
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/world/real/guest.c");
        let cc = Command::new("cc")
            .args(["-shared", "-fPIC", "-O1", "-Wall", "-Werror", "-pthread", "-o"])
            .arg(&made)
            .arg(&source)
            .status();
        assert!(cc.expect("a C compiler, `cc`").success(), "guest.c does not compile");
        // Whole at every moment: another test's process may be opening it.
        fs::rename(&made, &path).expect("the library in its place");
        path.to_str().expect("a path in UTF-8").to_owned()
    })
}

/// A symbol of a real library the scenario declares, as the function it is.
///
/// # Safety
///
/// `F` is the type of the symbol's function.
pub(crate) unsafe fn symbol<F: Copy>(w: &RealClockWorld, library: &str, name: &CStr) -> F {
    let file = CString::new(library).expect("no NUL");
    // SAFETY: the library's initialisers run on any thread, and need nothing of the process.
    let lib = unsafe { w.loader().open(&file, LoadFlags::NOW) }.expect("the host has the library");
    let found = w.loader().symbol(lib, name).expect("the library has the symbol");
    assert_eq!(size_of::<F>(), size_of_val(&found), "a function pointer");
    // SAFETY: the caller names the symbol's own type, and both are one pointer.
    unsafe { core::mem::transmute_copy(&found) }
}

/// The C library's functions.
#[derive(Clone, Copy)]
pub(crate) struct Guest {
    pub(crate) step: unsafe extern "C" fn(Fn1, *mut c_void) -> c_int,
    pub(crate) later: unsafe extern "C" fn(Fn1, *mut c_void, i64) -> c_int,
    pub(crate) wait: unsafe extern "C" fn(i64) -> c_int,
    pub(crate) crowded: unsafe extern "C" fn() -> c_int,
}

impl Guest {
    pub(crate) fn open(w: &RealClockWorld) -> Self {
        let path = guest_library();
        // SAFETY: each type is the function's in `guest.c`.
        unsafe {
            Self {
                step: symbol(w, path, c"cg_step"),
                later: symbol(w, path, c"cg_later"),
                wait: symbol(w, path, c"cg_wait"),
                crowded: symbol(w, path, c"cg_crowded"),
            }
        }
    }
    /// Runs `f` inside `cg_step`, under the library's lock.
    pub(crate) fn step<F: FnMut()>(self, w: &RealClockWorld, mut f: F) {
        unsafe extern "C" fn run<F: FnMut()>(f: *mut c_void) {
            // SAFETY: `cg_step` hands back the pointer it was given, within the call.
            unsafe { (*f.cast::<F>())() }
        }
        // SAFETY: `run` takes the pointer it is given, which outlives the call.
        let code = w.call::<Step>(()).run(|| unsafe { (self.step)(run::<F>, (&raw mut f).cast()) });
        assert_eq!(code, 0);
    }
    /// Runs `f` on the library's own thread, `after_ns` from now.
    pub(crate) fn later<F: FnOnce() + Send + 'static>(self, w: &RealClockWorld, after_ns: i64, f: F) {
        unsafe extern "C" fn run<F: FnOnce()>(f: *mut c_void) {
            // SAFETY: the library runs each callback once, with the box it was given.
            let f = unsafe { Box::from_raw(f.cast::<F>()) };
            f();
        }
        let f = Box::into_raw(Box::new(f));
        // SAFETY: `run` takes the box over, once.
        let code = w.call::<Later>(()).run(|| unsafe { (self.later)(run::<F>, f.cast(), after_ns) });
        assert_eq!(code, 0);
    }
}

/// A scenario over the C library, with `threads` and `more` of the document.
pub(crate) fn over_guest(threads: &str, more: &str) -> String {
    format!("world: {{ threads: {{ {threads} }}, libraries: {{ {}: {{ backend: real }} }}{more} }}", guest_library())
}
