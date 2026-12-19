//! The runner tier's test package; its tests are the `runner` binary, through `cleantest`'s
//! surface and `programs::harness`.

#[cfg(not(target_os = "linux"))]
compile_error!("cleantest builds on Linux only");
