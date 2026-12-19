//! The C structures the library hands the program: [`Object`].

use core::{fmt, ptr::NonNull};

/// A C structure of the library's, which the program holds a pointer to until it destroys it.
///
/// The card owns it, so a world that ends with objects alive frees them.
pub(crate) struct Object<T>(NonNull<T>);

// SAFETY: the structure is this value's allocation; the card reads and writes it under the cards'
// lock, and the program by the verbs' own rules, from any thread.
unsafe impl<T> Send for Object<T> {}

impl<T> fmt::Debug for Object<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Object({:p})", self.0)
    }
}

impl<T> Object<T> {
    /// Allocates `value`.
    pub(crate) fn new(value: T) -> Self {
        Self(NonNull::from(Box::leak(Box::new(value))))
    }
    /// The program's pointer.
    pub(crate) fn as_ptr(&self) -> *mut T {
        self.0.as_ptr()
    }
    /// Its address: what the library's tables know it by.
    pub(crate) fn at(&self) -> usize {
        self.0.addr().get()
    }
}

impl<T> Drop for Object<T> {
    fn drop(&mut self) {
        // SAFETY: `new` leaked a box of this type, and only this drop takes it back.
        drop(unsafe { Box::from_raw(self.0.as_ptr()) });
    }
}
