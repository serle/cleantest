//! The conformance suite's remaining parts, dual: the files part's path calls, the shared
//! regions, the environment and the loader, each one generic check run as one test on `Host`
//! (`_on_host`) and one on a test world (`_on_sim`).
//!
//! A test world's environment and loader are the empty host's (no variable a test did
//! not declare, no library), so a case states what holds on both: an unset name, an absent
//! library, an address no library maps.

use std::{ffi::CStr, path::Path, process, ptr::NonNull};

use cleantest_contract::SimWorld;
use worldports::{
    LoadFlags, OpenOptions, PageSize, StatxMask, World,
    conformance::{LoaderProbe, loader_coherence},
    prelude::*,
};
use worldports_host::Host;

use crate::support::{RealDescriptors, ScratchDir, expect, shape, world_from};

/// The path calls over a directory `d`: write, read back three ways, list, stat, rename and
/// remove, and the filesystem calls' answers' presence.
///
/// Doors: `fs.write`, `fs.read`, `fs.read_to_string`, `fs.read_dir`, `fs.metadata`, `fs.statfs`, `fs.fstatfs`, `fs.statx`, `fs.rename`, `fs.remove_file`.
fn paths<W: RealDescriptors>(w: &W, d: &Path) -> Vec<String> {
    let fs = w.fs();
    fs.create_dir_all(d).expect("mkdir");
    let a = d.join("a");
    let mut out = vec![format!("write {}", shape(&fs.write(&a, "hello")))];
    out.push(format!("read {:?}", fs.read(&a)));
    out.push(format!("read_to_string {:?}", fs.read_to_string(&a)));
    out.push(format!("read_dir {:?}", fs.read_dir(d).map(|v| v.iter().map(|e| e.name.clone()).collect::<Vec<_>>())));
    out.push(format!("metadata {:?}", fs.metadata(&a).map(|m| m.len)));
    out.push(format!("statfs {}", shape(&fs.statfs(&a))));
    let f = fs.open(&a, OpenOptions::new().read(true)).expect("open");
    out.push(format!("fstatfs {}", shape(&fs.fstatfs(&f))));
    out.push(format!("statx {:?}", fs.statx(&f, StatxMask::SIZE).map(|x| x.size)));
    drop(f);
    let b = d.join("b");
    out.push(format!("rename {}", shape(&fs.rename(&a, &b))));
    out.push(format!("old name {}", shape(&fs.metadata(&a))));
    out.push(format!("remove_file {}", shape(&fs.remove_file(&b))));
    out.push(format!("again {}", shape(&fs.remove_file(&b))));
    fs.remove_dir(d).expect("rmdir");
    out
}

/// What every world answers to [`paths`].
const PATHS: &[&str] = &[
    "write ok",
    "read Ok([104, 101, 108, 108, 111])",
    "read_to_string Ok(\"hello\")",
    "read_dir Ok([\"a\"])",
    "metadata Ok(5)",
    "statfs ok",
    "fstatfs ok",
    "statx Ok(5)",
    "rename ok",
    "old name errno 2",
    "remove_file ok",
    "again errno 2",
];

#[test]
#[cfg_attr(miri, ignore = "`statfs` and `statx` are foreign calls Miri cannot make")]
fn paths_on_host() {
    let dir = ScratchDir::new("cleantest-parts");
    expect(&paths(&Host, dir.path())).eq(PATHS);
}

#[test]
#[cfg_attr(miri, ignore = "`statfs` and `statx` are foreign calls Miri cannot make")]
fn paths_on_sim() {
    expect(&paths(&SimWorld::new(), Path::new("/var/lib/parts"))).eq(PATHS);
}

/// A region made, made again (`EEXIST`), opened by name, unlinked, and gone.
///
/// Doors: `shm.create`, `shm.open`, `shm.unlink`.
fn regions<W: RealDescriptors>(w: &W, name: &str) -> Vec<String> {
    let shm = w.shm();
    let r = shm.create(name, 4096, PageSize::Base);
    let mut out = vec![format!("create {}", shape(&r))];
    out.push(format!("again {}", shape(&shm.create(name, 4096, PageSize::Base))));
    out.push(format!("open {:?}", shm.open(name).map(|o| o.len())));
    out.push(format!("unlink {}", shape(&shm.unlink(name))));
    out.push(format!("gone {}", shape(&shm.open(name))));
    drop(r);
    out
}

/// What every world answers to [`regions`].
const REGIONS: &[&str] = &["create ok", "again errno 17", "open Ok(4096)", "unlink ok", "gone errno 2"];

#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn regions_on_host() {
    expect(&regions(&Host, &format!("cleantest-parts-host-{}", process::id()))).eq(REGIONS);
}

#[test]
#[cfg_attr(miri, ignore = "Miri does not support file-backed memory mappings")]
fn regions_on_sim() {
    expect(&regions(&SimWorld::new(), "orders")).eq(REGIONS);
}

/// A variable nobody set, and the temporary directory's form.
///
/// Doors: `env.var`, `env.var_os`, `env.vars`, `env.temp_dir`.
fn environment<W: RealDescriptors>(w: &W) -> Vec<String> {
    let env = w.env();
    let key = "CLEANTEST_PARTS_NEVER_SET";
    vec![
        format!("var {:?}", env.var(key)),
        format!("var_os {:?}", env.var_os(key)),
        format!("in vars {}", env.vars().iter().any(|(k, _)| k == key)),
        format!("temp_dir absolute {}", env.temp_dir().is_absolute()),
    ]
}

/// What every world answers to [`environment`].
const ENVIRONMENT: &[&str] = &["var None", "var_os None", "in vars false", "temp_dir absolute true"];

#[test]
fn environment_on_host() {
    expect(&environment(&Host)).eq(ENVIRONMENT);
}

#[test]
fn environment_on_sim() {
    expect(&environment(&SimWorld::new())).eq(ENVIRONMENT);
}

/// A library nobody has, a symbol no object defines, and an address no library maps; the main
/// program's link-map name is empty, so it has no file name.
///
/// Doors: `loader.in_process`, `loader.open`, `loader.main_program`, `loader.symbol`, `loader.versioned_symbol`, `loader.global_symbol`, `loader.global_versioned_symbol`, `loader.object_of`, `loader.file_of`, `loader.object_at`, `loader.is_undefined_at`, `loader.mapped_file_at`, `loader.symbol_at`.
fn loading<W: RealDescriptors>(w: &W) -> Vec<String> {
    let l = w.loader();
    let heap = Box::new(0u64);
    let at = NonNull::from(&*heap).cast();
    let main = l.main_program();
    vec![
        format!("in_process {:?}", l.in_process(c"libcleantest-none.so.9").is_some()),
        // SAFETY: no directory holds `libcleantest-none.so.9`, so nothing is loaded and no
        // initialiser runs.
        format!("open {}", unsafe { l.open(c"libcleantest-none.so.9", LoadFlags::standard()) }.is_ok()),
        format!("symbol {:?}", l.symbol(main, c"cleantest_parts_none")),
        format!("versioned {:?}", l.versioned_symbol(main, c"cleantest_parts_none", c"CT_9")),
        format!("global {:?}", l.global_symbol(c"cleantest_parts_none")),
        format!("global versioned {:?}", l.global_versioned_symbol(c"cleantest_parts_none", c"CT_9")),
        format!("main file {:?}", l.file_of(l.object_of(main))),
        format!("object_at heap {:?}", l.object_at(at).is_some()),
        format!("undefined at heap {}", l.is_undefined_at(at)),
        format!("mapped_file_at heap {:?}", l.mapped_file_at(at)),
        format!("symbol_at heap {:?}", l.symbol_at(at)),
    ]
}

/// What every world answers to [`loading`].
const LOADING: &[&str] = &[
    "in_process false",
    "open false",
    "symbol None",
    "versioned None",
    "global None",
    "global versioned None",
    "main file None",
    "object_at heap false",
    "undefined at heap false",
    "mapped_file_at heap None",
    "symbol_at heap None",
];

#[test]
#[cfg_attr(miri, ignore = "dlopen and dladdr are foreign calls Miri cannot make")]
fn loading_on_host() {
    expect(&loading(&Host)).eq(LOADING);
}

#[test]
#[cfg_attr(miri, ignore = "dlopen and dladdr are foreign calls Miri cannot make")]
fn loading_on_sim() {
    expect(&loading(&SimWorld::new())).eq(LOADING);
}

/// The loader keeps `Loader`'s coherence rules, by the contract's own check
/// (`conformance::loader_coherence`): with no probe, and with a probe of a library the loader
/// opens (`soname`) and a symbol its own object defines (`defined`). Each world names a library
/// it has: `Host` the C library, a test world its served fake.
///
/// Doors: `loader.open`, `loader.issuer`, `loader.link_map`, `loader.in_process`, `loader.symbol`, `loader.object_at`.
fn coherence<W: World>(w: &W, soname: &CStr, defined: &CStr) -> Vec<String> {
    let l = w.loader();
    let bare = loader_coherence(l, None);
    // SAFETY: each world's library is one whose open runs no initialiser: the C library is loaded
    // already, and a test world's fake runs no code.
    let library = unsafe { l.open(soname, LoadFlags::standard()) }.expect("a library the world has");
    let probe = LoaderProbe {
        library,
        defined,
        version: None,
        soname: Some(soname),
    };
    vec![format!("no probe {bare:?}"), format!("probed {:?}", loader_coherence(l, Some(probe)))]
}

/// What every world answers to [`coherence`].
const COHERENCE: &[&str] = &["no probe Ok(())", "probed Ok(())"];

#[test]
#[cfg_attr(miri, ignore = "dlopen and dladdr are foreign calls Miri cannot make")]
fn coherence_on_host() {
    expect(&coherence(&Host, c"libc.so.6", c"malloc")).eq(COHERENCE);
}

#[test]
#[cfg_attr(miri, ignore = "names a driver entry: Miri cannot read the link section")]
fn coherence_on_sim() {
    let w = world_from("libraries: { libctquote.so.1: {} }", "coherence").expect("a world");
    expect(&coherence(&w, c"libctquote.so.1", c"cq_post")).eq(COHERENCE);
    // Rule 8's checks hand the loader another world's token, which a test world declines, once
    // each by `symbol`, `versioned_symbol`, `object_of` and `file_of`, in both runs.
    expect(&w.take_declined().len()).eq(8);
}
