//! The conformance check of a crate's fakes: a fixed script over six fixture fakes, each call
//! made once announced to the world and once not, with the same answers and the same journal.
//!
//! ```text
//!  the crate under test writes          check::<F>(case) does, twice
//!  ─────────────────────────────        ──────────────────────────────────────────────
//!  six fakes over `calls::*`            a world from F::PROVIDERS alone
//!  a block for `libctconform.so.1`      the row's fault, then the call: w.call::<C>(..).run(fake)
//!  assert_fakes_conform! { .. }                                 and:    fake(..)
//!                                       the answer, the out-parameter, the journal: alike
//! ```
//!
//! A crate that writes its fakes with `#[fake]` passes by construction; one that writes the
//! sequence by hand finds here what it left out.

use core::{
    any,
    cell::Cell,
    ffi::{c_int, c_void},
    num::NonZeroI32,
};
use std::{
    borrow::ToOwned,
    format,
    string::{String, ToString as _},
    thread, thread_local,
    vec::Vec,
};

use worldports::{Convention, WorldExt as _};

use super::Providers;
use crate::{RunnerWorld as _, SimClock, SimWorld, TestId, WorldDecl};

/// The library file the fixture simulates.
pub const FILE: &str = "libctconform.so.1";
/// The version node every row of the fixture is bound to.
pub const NODE: &str = "CTCONFORM_1";

/// The fixture's entries, and their table.
pub mod calls {
    use core::{
        ffi::{c_int, c_void},
        num::NonZeroI32,
    };

    use worldports::{ByCode, CannotFail, Code};

    use super::ByWord;

    const CODES: &[Code] = &[("EINVAL", NonZeroI32::new(22).unwrap()), ("ENOMEM", NonZeroI32::new(12).unwrap())];

    macro_rules! entry {
        ($(#[$doc:meta])* $name:ident, $entry:literal, $handle:ty, $returned:ty, $fails:ty, $codes:expr) => {
            $(#[$doc])*
            #[expect(non_camel_case_types, reason = "named as the fixture's C function")]
            #[derive(Debug)]
            pub enum $name {}
            impl worldports::Call for $name {
                const ENTRY: &'static str = $entry;
            }
            impl worldports::LibraryCall for $name {
                type Handle = $handle;
                type Returned = $returned;
                type Fails = $fails;
                const CODES: &'static [Code] = $codes;
                const MAY_WAIT: bool = false;
                const MOVES_OWNERSHIP: bool = false;
            }
        };
    }
    entry!(
        /// `ctc_open`: returns its code, and writes a handle through its out-parameter; a failed call writes null there.
        open,
        "ctconform.open",
        (),
        c_int,
        ByCode,
        CODES
    );
    entry!(
        /// `ctc_create`: null with the code in the calling thread's word, which `ctc_word` answers.
        create,
        "ctconform.create",
        (),
        *mut c_void,
        ByWord,
        CODES
    );
    entry!(
        /// `ctc_word`: the address of the calling thread's error word. It cannot fail.
        word,
        "ctconform.word",
        (),
        *mut c_int,
        CannotFail,
        &[]
    );
    entry!(
        /// `ctc_walk`: reads the clock, then calls itself `depth` times more.
        walk,
        "ctconform.walk",
        u32,
        c_int,
        ByCode,
        CODES
    );
    entry!(
        /// `ctc_pair`: calls `ctc_open` and answers what it answered.
        pair,
        "ctconform.pair",
        (),
        c_int,
        ByCode,
        CODES
    );
    entry!(
        /// `ctc_crash`: panics.
        crash,
        "ctconform.crash",
        (),
        c_int,
        ByCode,
        CODES
    );
    worldports::library_calls! { "libctconform.so.1": [open, create, word, walk, pair, crash] }

    /// The fixture's table, for a block's `calls:`.
    pub use library_calls::TABLE as CALLS;
}

thread_local! {
    /// Whether the fixture's `word` answered another address than the world's own.
    static DIFFERED: Cell<bool> = const { Cell::new(false) };
}

/// The convention of [`calls::create`]: null, with the code in a word of the calling thread's
/// that is found by calling the library, as a library with its own error word does.
#[derive(Clone, Copy, Debug)]
pub struct ByWord {
    word: extern "C" fn() -> *mut c_int,
    own: Option<*mut c_int>,
}

impl ByWord {
    /// The convention over `word`, the fixture's fake of [`calls::word`]:
    /// `.convention_with(|_| unsafe { ByWord::through(ctc_word) })`.
    ///
    /// # Safety
    ///
    /// Each time it is called, `word` answers a pointer that is valid for a read and a write of
    /// one `c_int` on the calling thread, until that thread's next call of it.
    #[must_use]
    pub unsafe fn through(word: extern "C" fn() -> *mut c_int) -> Self {
        Self { word, own: None }
    }
    /// The check's own: it calls `word`, as `through`'s does, and reads and writes at `own`, the
    /// world's address of the calling thread's word. It reads through nothing `word` answered.
    fn asking(word: extern "C" fn() -> *mut c_int, own: *mut c_int) -> Self {
        Self { word, own: Some(own) }
    }
    fn at(&self) -> *mut c_int {
        let answered = (self.word)();
        match self.own {
            Some(own) => {
                if answered != own {
                    DIFFERED.set(true);
                }
                own
            }
            None => answered,
        }
    }
}

impl<T> Convention<*mut T> for ByWord {
    fn fail(&self, code: NonZeroI32) -> *mut T {
        // SAFETY: `at` is the world's own word of this thread (`asking`), or the pointer
        // `through`'s caller promised is valid for a write of one `c_int` on this thread.
        unsafe { self.at().write(code.get()) };
        core::ptr::null_mut()
    }
    fn code(&self, answer: &*mut T) -> Option<NonZeroI32> {
        if !answer.is_null() {
            return None;
        }
        // SAFETY: as in `fail`: valid for a read of one `c_int` on this thread.
        NonZeroI32::new(unsafe { self.at().read() })
    }
}

/// One row of the script.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum Case {
    /// A fault refuses `open`: the body does not run, and `refused` writes the out-parameter.
    Refused,
    /// A fault lets `open` run and reports it failed: what the body wrote stays.
    ReportedFailed,
    /// `create` is refused, and its convention calls the library for its word: told to nobody.
    ConventionCallsItsLibrary,
    /// The body of `create` answers `Err`: the convention makes the failed answer.
    BodyFails,
    /// `walk` calls itself: one call is told.
    CallsItself,
    /// `pair` calls `open`: one call is told.
    CallsAnother,
    /// `walk` reads the clock: the library's own read, told to nobody.
    OwnClockRead,
    /// The body of `crash` panics: a recorded failure, and the first of the entry's codes.
    Panics,
    /// `open` after the world's end: declined, with the first of its codes.
    AfterTheEnd,
}

impl Case {
    /// Every row.
    pub const ALL: &'static [Case] = &[
        Case::Refused,
        Case::ReportedFailed,
        Case::ConventionCallsItsLibrary,
        Case::BodyFails,
        Case::CallsItself,
        Case::CallsAnother,
        Case::OwnClockRead,
        Case::Panics,
        Case::AfterTheEnd,
    ];
}

/// The fixture of a crate under test: its block for [`FILE`], and its six fakes.
///
/// Each fake is a constant of the C type of its entry: a function of another type is E0308 at
/// its constant. [`check`] calls these constants and nothing else: it looks no symbol up, and
/// reads through no pointer one answers.
pub trait Fixture: 'static {
    /// The block that simulates [`FILE`], with a thread-local `ctc_word_value: c_int`.
    const PROVIDERS: &'static Providers;
    /// `ctc_open`, called with a pointer that is valid for the write of one pointer.
    const OPEN: unsafe extern "C" fn(out: *mut *mut c_void) -> c_int;
    /// `ctc_create`: null with `EINVAL` in the word for `n == 0`.
    const CREATE: extern "C" fn(n: u32) -> *mut c_void;
    /// `ctc_word`: the address of the calling thread's `ctc_word_value`.
    const WORD: extern "C" fn() -> *mut c_int;
    /// `ctc_walk`: reads the world's clock, then calls itself with `depth - 1` until 0.
    const WALK: extern "C" fn(depth: u32) -> c_int;
    /// `ctc_pair`: calls `ctc_open` and answers its code.
    const PAIR: extern "C" fn() -> c_int;
    /// `ctc_crash`: panics.
    const CRASH: extern "C" fn() -> c_int;
}

const UNTOUCHED: *mut c_void = core::ptr::without_provenance_mut(0xdead);
const EINVAL: i32 = 22;
const ENOMEM: i32 = 12;

/// A world that simulates [`FILE`] from `F`'s block, with `fault` (a JSON map of faults) armed.
fn world<F: Fixture>(case: Case, way: &str, faults: serde_json::Value) -> SimWorld {
    super::hand_over(&[F::PROVIDERS]);
    let decl = serde_json::json!({ "libraries": { FILE: {} }, "faults": faults });
    let mut decl: WorldDecl = serde_json::from_value(decl).unwrap_or_else(|e| panic!("conformance: the check's own declaration does not read: {e}"));
    // A family's conformance suite runs on the measured setting, which the machine shows.
    decl.measured = true;
    let id = TestId::new(&format!("conformance {} {case:?} {way} {:?}", any::type_name::<F>(), thread::current().id()), None);
    let w = SimWorld::build(decl, SimClock::at_zero(), id).unwrap_or_else(|e| panic!("conformance: the fixture's block does not load: {e}"));
    assert!(w.provider(FILE).is_some(), "conformance: the fixture's block has no file `{FILE}`");
    // This thread opened the file in this world: an unannounced call here belongs to it.
    super::opened(&w.inner_ref().process.libraries, FILE);
    w
}

/// The journal's lines of the fixture's entries, without their times.
fn told(w: &SimWorld) -> Vec<String> {
    let lines = w.inner_ref().process.journal.lines();
    lines
        .iter()
        .filter(|l| l.starts_with("ctconform."))
        .map(|l| l.rsplit_once(" @").map_or(l.as_str(), |(l, _)| l).to_owned())
        .collect()
}

/// The address of the calling thread's `ctc_word_value` in `w`: the world's own memory.
fn word_of(w: &SimWorld) -> *mut c_int {
    match w.provider(FILE) {
        Some(e) => e.thread_local::<c_int>("ctc_word_value"),
        None => panic!("conformance: the world does not simulate `{FILE}`"),
    }
}

fn read(word: *mut c_int) -> c_int {
    // SAFETY: `word` is `e.thread_local::<c_int>` of this thread: the world made it as a `c_int`
    // (checked by its type), and it lives as long as this thread and the world.
    unsafe { word.read() }
}

macro_rules! must {
    ($cond:expr, $case:expr, $way:expr, $($why:tt)*) => {
        assert!($cond, "conformance, {:?}, {}: {}", $case, $way, format!($($why)*))
    };
}

/// Runs one row over the fixture `F`, once announced and once not, and panics with what
/// differed. Each way has a world of its own, built from `F::PROVIDERS`.
///
/// # Panics
///
/// With the row, the way and what differed from the script.
pub fn check<F: Fixture>(case: Case) {
    let open = |w: &SimWorld, announced: bool| -> (c_int, *mut c_void) {
        let mut out = UNTOUCHED;
        let at = &raw mut out;
        // SAFETY: the contract of `Fixture::OPEN`: `at` is a local's address, valid for the
        // write of one pointer.
        let call = || unsafe { (F::OPEN)(at) };
        let rc = if announced { w.call::<calls::open>(()).run(call) } else { call() };
        (rc, out)
    };
    let create = |w: &SimWorld, announced: bool, way: &str, n: u32| -> (*mut c_void, c_int) {
        let at = word_of(w);
        DIFFERED.set(false);
        let answer = if announced {
            w.call::<calls::create>(()).convention(ByWord::asking(F::WORD, at)).run(|| (F::CREATE)(n))
        } else {
            (F::CREATE)(n)
        };
        must!(!DIFFERED.get(), case, way, "the fixture's `word` does not answer the block's thread-local `ctc_word_value`");
        (answer, read(at))
    };
    let fault = |entry: &str, code: &str| serde_json::json!({ entry: { "fail": code, "nth": 1 } });
    let mut ways: Vec<Vec<String>> = Vec::new();
    for announced in [true, false] {
        let way = if announced { "announced" } else { "not announced" };
        let w = match case {
            Case::Refused => {
                let w = world::<F>(case, way, fault("ctconform.open", "ENOMEM"));
                let (rc, out) = open(&w, announced);
                must!(rc == ENOMEM, case, way, "the program got {rc}, not the fault's code {ENOMEM}");
                if announced {
                    must!(out == UNTOUCHED, case, way, "the fake was reached: the out-parameter is not as the caller left it");
                } else {
                    must!(out.is_null(), case, way, "`refused` did not write null to the out-parameter: it holds {out:?}");
                }
                must!(told(&w) == ["ctconform.open → ENOMEM (world.faults)"], case, way, "the journal is {:?}", told(&w));
                w
            }
            Case::ReportedFailed => {
                let w = world::<F>(case, way, fault("ctconform.open", "EINVAL"));
                w.inner_ref().process.machine.faults.report_after_run("ctconform.open");
                let (rc, out) = open(&w, announced);
                must!(rc == EINVAL, case, way, "the program got {rc}, not the reported code {EINVAL}");
                must!(out != UNTOUCHED && !out.is_null(), case, way, "the out-parameter does not hold what the body wrote: {out:?}");
                must!(told(&w) == ["ctconform.open → EINVAL (world.faults, after the call ran)"], case, way, "the journal is {:?}", told(&w));
                w
            }
            Case::ConventionCallsItsLibrary => {
                let w = world::<F>(case, way, fault("ctconform.create", "ENOMEM"));
                let (answer, word) = create(&w, announced, way, 1);
                must!(
                    answer.is_null() && word == ENOMEM,
                    case,
                    way,
                    "the failed answer is {answer:?} with {word} in the word, not null with {ENOMEM}"
                );
                must!(
                    told(&w) == ["ctconform.create → ENOMEM (world.faults)"],
                    case,
                    way,
                    "the convention's call into its library was told: the journal is {:?}",
                    told(&w)
                );
                w
            }
            Case::BodyFails => {
                let w = world::<F>(case, way, serde_json::json!({}));
                let (answer, word) = create(&w, announced, way, 0);
                must!(
                    answer.is_null() && word == EINVAL,
                    case,
                    way,
                    "the failed answer is {answer:?} with {word} in the word, not null with {EINVAL}"
                );
                let other = thread::scope(|s| s.spawn(|| read(word_of(&w))).join()).unwrap_or(-1);
                must!(other == 0, case, way, "another thread's word holds {other}");
                must!(told(&w) == ["ctconform.create → EINVAL"], case, way, "the journal is {:?}", told(&w));
                must!((F::WORD)() == word_of(&w), case, way, "the fixture's `word` does not answer the block's thread-local `ctc_word_value`");
                w
            }
            Case::CallsItself | Case::OwnClockRead => {
                let depth = u32::from(case == Case::CallsItself);
                let w = world::<F>(case, way, serde_json::json!({}));
                let before = w.inner_ref().process.journal.lines().len();
                let rc = if announced { w.call::<calls::walk>(depth).run(|| (F::WALK)(depth)) } else { (F::WALK)(depth) };
                must!(rc == 0, case, way, "`walk({depth})` answered {rc}, not 0");
                must!(told(&w) == ["ctconform.walk → ok"], case, way, "one line for the outer call: the journal is {:?}", told(&w));
                let after = w.inner_ref().process.journal.lines().len();
                must!(
                    after == before + 1,
                    case,
                    way,
                    "the fake's own calls of the world were told: {} lines were written, not one",
                    after - before
                );
                w
            }
            Case::CallsAnother => {
                let w = world::<F>(case, way, serde_json::json!({}));
                let rc = if announced { w.call::<calls::pair>(()).run(|| (F::PAIR)()) } else { (F::PAIR)() };
                must!(rc == 0, case, way, "`pair` answered {rc}, not what `open` answered");
                must!(told(&w) == ["ctconform.pair → ok"], case, way, "the journal is {:?}", told(&w));
                w
            }
            Case::Panics => {
                let w = world::<F>(case, way, serde_json::json!({}));
                let rc = if announced { w.call::<calls::crash>(()).run(|| (F::CRASH)()) } else { (F::CRASH)() };
                must!(rc == EINVAL, case, way, "the program got {rc}, not the failed answer with the first of the entry's codes");
                let failures = w.take_declined();
                must!(
                    failures.len() == 1 && failures[0].to_string().contains("ctconform.crash"),
                    case,
                    way,
                    "the failure does not name the entry: {failures:?}"
                );
                w
            }
            Case::AfterTheEnd => {
                let owner = world::<F>(case, way, serde_json::json!({}));
                let w = owner.clone();
                drop(owner);
                let (rc, out) = open(&w, announced);
                must!(rc == EINVAL, case, way, "the program got {rc}, not the first of the entry's codes");
                if announced {
                    must!(out == UNTOUCHED, case, way, "the body ran after the world's end");
                } else {
                    must!(out.is_null(), case, way, "`refused` did not write the out-parameter: it holds {out:?}");
                }
                w
            }
        };
        ways.push(told(&w));
    }
    assert!(
        ways[0] == ways[1],
        "conformance, {case:?}: the two ways differ:\n  announced:     {:?}\n  not announced: {:?}",
        ways[0],
        ways[1]
    );
}

/// Writes the fixture's type and one `#[test]` for each row of the script.
///
/// `assert_fakes_conform! { providers: PROVIDERS, open: ctc_open, create: ctc_create, word: ctc_word, walk: ctc_walk, pair: ctc_pair, crash: ctc_crash }`
#[macro_export]
macro_rules! assert_fakes_conform {
    (providers: $providers:path, open: $open:path, create: $create:path, word: $word:path, walk: $walk:path, pair: $pair:path, crash: $crash:path $(,)?) => {
        #[doc(hidden)]
        #[allow(non_camel_case_types)]
        pub enum __conformance_fixture {}
        impl $crate::provider::conformance::Fixture for __conformance_fixture {
            const PROVIDERS: &'static $crate::provider::Providers = &$providers;
            const OPEN: unsafe extern "C" fn(*mut *mut ::core::ffi::c_void) -> ::core::ffi::c_int = $open;
            const CREATE: extern "C" fn(u32) -> *mut ::core::ffi::c_void = $create;
            const WORD: extern "C" fn() -> *mut ::core::ffi::c_int = $word;
            const WALK: extern "C" fn(u32) -> ::core::ffi::c_int = $walk;
            const PAIR: extern "C" fn() -> ::core::ffi::c_int = $pair;
            const CRASH: extern "C" fn() -> ::core::ffi::c_int = $crash;
        }
        $crate::assert_fakes_conform!(@each refused Refused, reported_failed ReportedFailed, convention_calls_its_library ConventionCallsItsLibrary, body_fails BodyFails,
            calls_itself CallsItself, calls_another CallsAnother, own_clock_read OwnClockRead, panics Panics, after_the_end AfterTheEnd);
    };
    (@each $($name:ident $case:ident),*) => {
        $(
            #[test]
            fn $name() {
                $crate::provider::conformance::check::<__conformance_fixture>($crate::provider::conformance::Case::$case)
            }
        )*
    };
    ($($other:tt)*) => {
        ::core::compile_error!("assert_fakes_conform! takes seven keys, in this order: `providers:`, the block, then `open:`, `create:`, `word:`, `walk:`, `pair:` and `crash:`, each the fixture's fake of that entry");
    };
}
