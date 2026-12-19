//! The version, and the getter, both callable before `cuInit`.

use core::ffi::{CStr, c_char, c_int, c_void};

use devlib_cuda::{
    Cuda,
    abi::{CUdriverProcAddressQueryResult as Found, CUresult},
};

use super::{FUNCTIONS, OK};
use crate::model::DRIVER;

/// The names the getter knows by another function from some version on: an old table asks for
/// what they meant before.
const RENAMED: [(&str, u32); 4] = [("cuCtxCreate", 11_040), ("cuEventElapsedTime", 12_080), ("cuCtxSynchronize", 13_000), ("cuCtxGetDevice", 13_000)];

pub(super) unsafe extern "C" fn cuDriverGetVersion(version: *mut c_int) -> CUresult {
    if version.is_null() {
        return CUresult::INVALID_VALUE;
    }
    // SAFETY: the caller's place for the number.
    unsafe { version.write(DRIVER) };
    OK
}

/// Answers the function `name` meant at `version`.
pub(super) unsafe extern "C" fn cuGetProcAddress_v2(name: *const c_char, address: *mut *mut c_void, version: c_int, _: u64, found: *mut c_int) -> CUresult {
    if name.is_null() || address.is_null() {
        return CUresult::INVALID_VALUE;
    }
    // SAFETY: the caller's C string.
    let name = unsafe { CStr::from_ptr(name) }.to_bytes();
    let (at, how) = function(name, u32::try_from(version).unwrap_or(0));
    // SAFETY: the caller's place for the address.
    unsafe { address.write(at.cast_mut().cast()) };
    if !found.is_null() {
        // SAFETY: the caller's place for the answer.
        unsafe { found.write(how.0.cast_signed()) };
    }
    // A name it lacks is no failure of the call's: the null address and `found` say so.
    OK
}

fn function(name: &[u8], version: u32) -> (*const (), Found) {
    let null = core::ptr::null();
    if RENAMED.iter().any(|(n, from)| n.as_bytes() == name && version >= *from) {
        return (null, Found::SYMBOL_NOT_FOUND);
    }
    let mut known = false;
    for row in Cuda::CATALOGUE.iter().filter(|row| row.symbol.as_bytes() == name) {
        let Some((_, at)) = FUNCTIONS.iter().find(|(f, _)| *f == row.name) else { continue };
        if row.since.and_then(devlib::Version::as_number).is_none_or(|since| since <= version) {
            return (at.0, Found::SUCCESS);
        }
        known = true;
    }
    (null, if known { Found::VERSION_NOT_SUFFICIENT } else { Found::SYMBOL_NOT_FOUND })
}
