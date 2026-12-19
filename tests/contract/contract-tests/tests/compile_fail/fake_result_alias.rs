//! A fake that can fail writes `Result<T, NonZeroI32>` out: the attribute reads the type as written, and an alias hides it.
#![allow(missing_docs, dead_code, unused_variables, unused_imports, reason = "a misuse fixture: only its compile error matters")]

use core::{ffi::{c_int, c_void}, num::NonZeroI32};

use cleantest_sim::provider::{Accepted, KeysError, Provider, fake, library_fakes};

pub mod t {
    use core::{ffi::{c_int, c_void}, num::NonZeroI32};
    use worldports::{ByCode, CannotFail, Code};
    const CODES: &[Code] = &[("EINVAL", NonZeroI32::new(22).unwrap())];
    macro_rules! entry {
        ($name:ident, $entry:literal, $handle:ty, $returned:ty, $fails:ty, $codes:expr) => {
            #[allow(non_camel_case_types)]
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
    entry!(open, "t.open", (), c_int, ByCode, CODES);
    entry!(on_q, "t.on_q", u64, c_int, ByCode, CODES);
    entry!(burst, "t.burst", u64, u16, CannotFail, &[]);
    entry!(create, "t.create", (), *mut c_void, super::Word, CODES);
    worldports::library_calls! { "libt.so.1": [open, on_q, burst, create] }
    pub use library_calls::TABLE as CALLS;
}
/// A convention that holds state: the entry's wrapper gives it, and a fake must say how.
pub struct Word(pub *mut c_int);
impl<T> worldports::Convention<*mut T> for Word {
    fn fail(&self, _code: NonZeroI32) -> *mut T {
        core::ptr::null_mut()
    }
    fn code(&self, _answer: &*mut T) -> Option<NonZeroI32> {
        None
    }
}
type Answered = Result<c_int, NonZeroI32>;
#[fake(entry = t::open)]
extern "C" fn aliased(e: &Provider<'_>) -> Answered {
    Ok(0)
}

fn main() {}
