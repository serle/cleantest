//! Unit tests of the crate's pieces.

#[cfg(feature = "alloc")]
mod duration;
mod invariant;
#[cfg(feature = "alloc")]
mod matcher;
mod report;
#[cfg(feature = "alloc")]
mod size;

use std::{format, string::String, vec::Vec};

use crate::{Report, Sink};

/// The events `v` writes, each as its `Debug` text.
fn events(v: &(impl Report + ?Sized)) -> Vec<String> {
    let mut out = Vec::new();
    v.report(Sink::new(&mut |e| out.push(format!("{e:?}"))));
    out
}
