//! The gates read `cleantest-contract`' own `sim` feature: their tokens are kept with it and
//! dropped without it.

#[cfg(not(feature = "sim"))]
use crate::__scripted;
use crate::__sim;

#[cfg(not(feature = "sim"))]
#[test]
fn a_production_build_drops_what_the_gate_holds() {
    // Expanded, this would not compile: without `sim` the gate writes nothing.
    __sim! { compile_error!("the gate kept its tokens without `sim`"); }
    __scripted! { [const KEPT: u8 = 7;] [states = [A]] [garbage that is never parsed] }
    assert_eq!(KEPT, 7);
}

#[cfg(feature = "sim")]
#[test]
fn a_test_build_keeps_what_the_gate_holds() {
    __sim! { const KEPT: u8 = 7; }
    assert_eq!(KEPT, 7);
}
