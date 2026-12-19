//! Builds the fixture's C library, `libctquote.so.1`, with the host's C compiler into the build's
//! output directory, and names its path to the crate (`CTQUOTE_LIB`).

use std::{env, path::PathBuf, process::Command};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    let lib = out.join("libctquote.so.1");
    let cc = env::var_os("CC").unwrap_or_else(|| "cc".into());
    let status = Command::new(&cc)
        .args(["-Wall", "-Wextra", "-Werror", "-O2", "-shared", "-fPIC", "-Wl,-soname,libctquote.so.1", "-o"])
        .arg(&lib)
        .arg("c/ctquote.c")
        .status()
        .expect("the C compiler runs");
    assert!(status.success(), "the C compiler failed on c/ctquote.c");
    println!("cargo::rerun-if-changed=c/ctquote.c");
    println!("cargo::rerun-if-changed=c/ctquote.h");
    println!("cargo::rerun-if-env-changed=CC");
    println!("cargo::rustc-env=CTQUOTE_LIB={}", lib.display());
}
