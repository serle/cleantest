//! The conformance suite's read checks of the host model: each projection against the
//! real kernel's file on the host that runs the suite. A format check holds for any machine (the
//! default one projects files laid out as this kernel lays them out); a value check holds for a
//! machine captured from this host (`spec_from_host`), whose projections must read as the
//! host's files do. Read checks need no privilege; the write checks need root, so the suite
//! prints their `sudo` commands for the user to run.
//!
//! Dual: the files read through a world's `Fs`, one generic check run as one test on `Host`
//! (`_on_host`) and one on a test world (`_on_sim`). The model's own checks name no world: they
//! check the projection the test world serves, below the world.

use std::{collections::BTreeMap, fs};

use cleantest_contract::SimWorld;
use cleantest_machine::{Machine, MachineSpec, ProcessView, check, check_values, spec_from_host};
use worldports::{World, prelude::*};
use worldports_host::Host;

use crate::support::expect;

/// The files the read checks compare, where this host has them.
const FILES: &[&str] = &[
    "/proc/meminfo",
    "/proc/cmdline",
    "/proc/sys/kernel/osrelease",
    "/proc/sys/kernel/io_uring_disabled",
    "/proc/sys/kernel/random/boot_id",
    "/proc/sys/vm/nr_hugepages",
    "/sys/kernel/mm/transparent_hugepage/enabled",
    "/sys/kernel/mm/transparent_hugepage/defrag",
    "/sys/kernel/mm/transparent_hugepage/shmem_enabled",
    "/sys/kernel/mm/hugepages/hugepages-2048kB/nr_hugepages",
    "/sys/kernel/mm/hugepages/hugepages-2048kB/free_hugepages",
    "/sys/kernel/mm/hugepages/hugepages-1048576kB/nr_hugepages",
    "/sys/kernel/mm/hugepages/hugepages-1048576kB/free_hugepages",
    "/sys/devices/system/cpu/online",
    "/sys/devices/system/cpu/possible",
    "/sys/devices/system/cpu/present",
    "/sys/devices/system/cpu/isolated",
    "/sys/devices/system/node/online",
    "/sys/devices/system/node/possible",
    "/sys/devices/system/node/has_memory",
    "/sys/devices/system/node/has_cpu",
    "/sys/devices/system/node/node0/cpulist",
    "/sys/devices/system/node/node0/distance",
    "/sys/devices/system/node/node0/meminfo",
    "/sys/devices/system/node/node0/hugepages/hugepages-2048kB/nr_hugepages",
    "/sys/devices/system/node/node0/hugepages/hugepages-2048kB/free_hugepages",
    "/sys/devices/system/node/node0/hugepages/hugepages-1048576kB/nr_hugepages",
    "/sys/devices/system/node/node0/hugepages/hugepages-1048576kB/free_hugepages",
];

/// The real host's texts of `FILES`, those it has.
fn host() -> BTreeMap<String, String> {
    FILES.iter().filter_map(|p| fs::read_to_string(p).ok().map(|t| ((*p).to_owned(), t))).collect()
}

fn project(m: &Machine, path: &str) -> Option<String> {
    m.project(path, &ProcessView::default()).and_then(|p| p.text().map(str::to_owned))
}

/// The host files, read through `w`'s `Fs`, are laid out as this host's own: the format check of
/// each against the real kernel's text, and the files a world could not read.
///
/// Doors: `fs.read_to_string`.
fn read_through_the_world<W: World>(w: &W) -> Vec<String> {
    let real = host();
    assert!(real.len() > FILES.len() / 2, "this host has only {} of the files", real.len());
    real.iter()
        .filter_map(|(p, text)| match w.fs().read_to_string(p) {
            Err(e) => Some(format!("{p}: {e}")),
            Ok(got) => check(p, &got, text).err().map(|e| e.to_string()),
        })
        .collect()
}

/// What every world answers to [`read_through_the_world`]: no difference.
const READ_THROUGH_THE_WORLD: &[&str] = &[];

#[test]
#[cfg_attr(miri, ignore = "reads the host's /proc and /sys")]
fn read_through_the_world_on_host() {
    expect(&read_through_the_world(&Host)).eq(READ_THROUGH_THE_WORLD);
}

#[test]
#[cfg_attr(miri, ignore = "reads the host's /proc and /sys")]
fn read_through_the_world_on_sim() {
    expect(&read_through_the_world(&SimWorld::new())).eq(READ_THROUGH_THE_WORLD);
}

/// The default machine's projections are laid out as this host's files.
///
/// No world: the model's own check, of the projection a test world serves.
#[test]
#[cfg_attr(miri, ignore = "reads the host's /proc and /sys")]
fn the_default_machines_files_are_laid_out_as_this_hosts() {
    let real = host();
    assert!(real.len() > FILES.len() / 2, "this host has only {} of the files", real.len());
    let m = Machine::new(MachineSpec::default()).expect("the default machine");
    let wrong: Vec<String> = real
        .iter()
        .filter_map(|(p, text)| match project(&m, p) {
            None => Some(format!("{p}: not projected")),
            Some(model) => check(p, &model, text).err().map(|e| e.to_string()),
        })
        .collect();
    assert!(wrong.is_empty(), "format differences:\n{}", wrong.join("\n"));
}

/// A machine captured from this host projects its files' values.
///
/// No world: the model's own check; a test world's machine is declared, not captured.
#[test]
#[cfg_attr(miri, ignore = "reads the host's /proc and /sys")]
fn a_machine_captured_from_this_host_reads_as_its_files() {
    let real = host();
    let m = Machine::new(spec_from_host(&real)).expect("the captured machine");
    let wrong: Vec<String> = real
        .iter()
        .filter_map(|(p, text)| match project(&m, p) {
            None => Some(format!("{p}: not projected")),
            Some(model) => check_values(p, &model, text).err().map(|e| e.to_string()),
        })
        .collect();
    assert!(wrong.is_empty(), "value differences:\n{}", wrong.join("\n"));
}

/// The write checks need root: the suite never runs them, it prints them for the user to run
/// and paste back. Each writes a knob, reads it back through the kernel, and restores it.
///
/// No world: a world never writes the host's knobs.
#[test]
fn the_write_checks_are_printed_for_the_user() {
    let commands = [
        "cat /proc/sys/vm/nr_hugepages; echo 2 | sudo tee /proc/sys/vm/nr_hugepages; grep -E 'HugePages_(Total|Free)' /proc/meminfo; cat /sys/kernel/mm/hugepages/hugepages-2048kB/nr_hugepages",
        "cat /sys/kernel/mm/transparent_hugepage/enabled; echo never | sudo tee /sys/kernel/mm/transparent_hugepage/enabled; cat /sys/kernel/mm/transparent_hugepage/enabled; echo madvise | sudo tee /sys/kernel/mm/transparent_hugepage/enabled",
        "echo 0 | sudo tee /proc/sys/vm/nr_hugepages",
    ];
    for c in commands {
        println!("write check (run as root, paste the output back): {c}");
    }
    assert_eq!(commands.len(), 3);
}
