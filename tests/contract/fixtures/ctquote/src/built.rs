//! Where this crate's build put the real library.

use core::ffi::CStr;

/// The path of the real library this crate's build made.
pub const BUILT_LIBRARY: &CStr = match CStr::from_bytes_with_nul(concat!(env!("CTQUOTE_LIB"), "\0").as_bytes()) {
    Ok(path) => path,
    Err(_) => panic!("the build script's library path holds no NUL byte"),
};
