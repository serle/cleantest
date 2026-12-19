//! The program's bytes as the polling thread moves them, over TCP.

use core::ptr::NonNull;

use cleantest_sim::provider::Provider;

/// Copies `len` bytes out.
///
/// # Safety
///
/// They are the program's, valid for a read and written by nobody meanwhile.
pub(super) unsafe fn read(e: &Provider<'_>, at: *const u8, len: usize) -> Vec<u8> {
    let mut bytes = vec![0; len];
    match NonNull::new(at.cast_mut()).and_then(|at| e.memories().memory_at(at)) {
        Some((memory, offset)) => memory.read_bytes(offset, &mut bytes),
        // SAFETY: by the contract.
        None => unsafe { at.copy_to_nonoverlapping(bytes.as_mut_ptr(), len) },
    }
    bytes
}

/// Copies `bytes` in.
///
/// # Safety
///
/// The place is the program's, lent to the command that ends now, so nobody else uses it.
pub(super) unsafe fn write(e: &Provider<'_>, at: *mut u8, bytes: &[u8]) {
    match NonNull::new(at).and_then(|at| e.memories().memory_at(at)) {
        Some((memory, offset)) => memory.write_bytes(offset, bytes),
        // SAFETY: by the contract.
        None => unsafe { at.copy_from_nonoverlapping(bytes.as_ptr(), bytes.len()) },
    }
}
