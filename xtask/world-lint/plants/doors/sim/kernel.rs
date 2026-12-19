//! The planted `SimKernel`: `knock` is left to the trait's default, and `wave` is a real call it
//! admits on purpose.

const ADMITTED: [RawCall; 1] = [RawCall::Wave];

unsafe impl crate::Kernel for SimKernel {
    fn enter(&self) {}
    fn leave(&self) {}
    fn ring(&self) {}
    fn leak(&self) {}
}
