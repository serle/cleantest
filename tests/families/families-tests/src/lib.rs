//! The families tier's test package; its tests are the `families` binary: each family's
//! conformance cases on its simulated cards, and on real ones under `test_hw`.

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest builds on Linux only");

#[cfg(feature = "test_hw")]
pub mod desktop;
