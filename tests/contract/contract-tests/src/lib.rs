//! The contract tier's test package; its tests are the `contract` binary.
//!
//! The tests reach `cleantest-contract` through its surface, with two exceptions, each named in
//! its module's header: the conformance suite reads the tier's internal `cleantest-machine`, and
//! the catalogue, points, shared-memory and sweep tests name the hidden `__private` items a
//! scenario's load uses (the catalogue table and the world built from its declaration).

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest builds on Linux only");
