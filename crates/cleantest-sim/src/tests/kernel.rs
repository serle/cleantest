//! A test world's kernel check reads the running kernel as well as the declared one.

use worldports::{KernelTooOld, KernelVersion};

use crate::both_kernels;

fn too_old(found: &str) -> KernelTooOld {
    KernelVersion::check_release(found).expect_err("a release older than the floor")
}

#[test]
fn an_older_running_kernel_is_refused_whatever_the_world_declares() {
    assert_eq!(both_kernels(&Err(too_old("6.12.0")), "7.0.0-44-generic"), Err(too_old("6.12.0")));
}

#[test]
fn an_older_declared_kernel_is_refused_on_a_current_one() {
    assert_eq!(both_kernels(&Ok(()), "6.12.0"), Err(too_old("6.12.0")));
}

#[test]
fn both_current_kernels_pass() {
    assert_eq!(both_kernels(&Ok(()), "7.0.0-44-generic"), Ok(()));
}
