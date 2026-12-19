//! `cargo xtask world-lint`: every system call a SUT makes goes through its world, checked by
//! construction rather than by review.
//!
//! The lane runs five checks over every SUT crate's production code (the lane file's `suts:`),
//! numbered as it prints them:
//!
//! 1. **The deny-list is generated** (`deny.rs`, `walk.rs`, `clippy::oracle`): every function
//!    and method `libc`, `rustix`, `nix`, tokio's I/O modules and std's system-call modules
//!    export on the target, minus the reviewed exclusions (`exclusions.yaml`, a reason per
//!    group), is in `xtask/world-lint/clippy.toml`. The lane regenerates it and fails on any
//!    difference, on a stale exclusion, and on a pin that differs from `Cargo.lock`; the sample
//!    snippet (`tests/runner/fixtures/programs/clippy.toml`) must be an excerpt of it.
//! 2. **The lint** (`clippy.rs`): clippy runs over each SUT with that list
//!    (`CLIPPY_CONF_DIR`), `disallowed_methods` and `disallowed_types` denied; every call it
//!    flags is a finding, and the count is the SUT's world calls outside its world. The
//!    contract crates (`contract:`, `worldports`), which are to make no call, are linted the same
//!    way from a copy of their resolved source, with every feature on (`contract.rs`); the calls
//!    one does make are named in the lane file, each with its reason.
//! 3. **The dependency check** (`deps.rs`): an allowlist that fails closed; and a runtime
//!    crate's kernel features (tokio's `net`, `fs`, `time`, `process`, `signal`) on only
//!    through an adapter crate or with an `nm` proof of the release binary (`features.rs`,
//!    `nm.rs`).
//! 4. **The source scan** (`scan.rs`): `extern` blocks declaring a C library symbol (by name or
//!    `#[link_name]`), `extern` blocks and `#[link]` outside the `ffi` module, `asm!`,
//!    `global_asm!` and `naked_asm!` system calls and cycle-counter reads; and, in a provider's
//!    simulated library, no state outside the world.
//! 5. **The door-pair check** (`doors.rs`, cleantest's own workspace): every door of the world
//!    contract (a row of worldports' own method table, `methods.rs`) has its `SimWorld` side and
//!    a conformance case, or is named with its reason in the world's declaration; the case
//!    convention is in `doors.rs`.
//!
//! Only the world's own crates (`worldports-host`'s `Host` and `cleantest-contract`'s
//! `SimWorld`, `world:` crates, never scanned) make the denied calls; no module of a SUT is exempt. `--regen` rewrites the list after review;
//! `--plants` runs every check against its planted violations (`plants.rs`) and passes only if
//! each is caught.

mod cfg;
mod clippy;
mod contract;
mod data;
mod deny;
mod deps;
mod doors;
mod features;
mod methods;
mod nm;
mod plants;
mod run_calls;
mod scan;
mod sim_source;
mod walk;

#[cfg(test)]
mod tests;

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use serde_json::Value;

use self::data::{Allowed, Class, Exclusion, Lane, Sources};
use crate::{error::Error, metadata};

/// The command line's choices.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Options {
    /// Run the plants instead of the checks.
    pub(crate) plants: bool,
    /// Rewrite the shipped list from the sources.
    pub(crate) regen: bool,
    /// Print the walked universe and stop.
    pub(crate) universe: bool,
    /// The lane file (default: `<root>/world-lint.yaml`, else cleantest's own).
    pub(crate) config: Option<PathBuf>,
}

/// Everything the checks read.
struct Inputs {
    lane: Lane,
    sources: Sources,
    exclusions: Vec<Exclusion>,
    allow: Vec<Allowed>,
    /// The paths the list must deny whatever the exclusions say.
    must_deny: Vec<String>,
    /// The shipped list's text.
    shipped: String,
}

impl Inputs {
    fn load(root: &Path, config: Option<&Path>) -> Result<Self, Error> {
        let dir = data::data_dir();
        let lane_file = config.map_or_else(
            || {
                let own = root.join("world-lint.yaml");
                if own.is_file() { own } else { dir.join("lane.yaml") }
            },
            Path::to_path_buf,
        );
        let lane: Lane = data::load(&lane_file)?;
        let mut allow: Vec<Allowed> = data::load(&dir.join("allowlist.yaml"))?;
        allow.extend(lane.allow.iter().cloned());
        let shipped_path = dir.join("clippy.toml");
        Ok(Self {
            sources: data::load(&dir.join("sources.yaml"))?,
            exclusions: data::load(&dir.join("exclusions.yaml"))?,
            must_deny: data::load(&dir.join("must_deny.yaml"))?,
            shipped: fs::read_to_string(&shipped_path).map_err(Error::io(&shipped_path))?,
            lane,
            allow,
        })
    }

    /// The C symbols the list denies (`libc::open` -> `open`).
    fn libc_symbols(&self) -> BTreeSet<String> {
        deny::listed_paths(&self.shipped)
            .into_iter()
            .filter_map(|p| p.strip_prefix("libc::").filter(|n| !n.contains("::")).map(str::to_owned))
            .collect()
    }
}

/// Runs the lane.
///
/// # Errors
///
/// Returns [`Error::WorldLintFailed`] with the number of problems, or an error when a source,
/// a data file or cargo cannot be read or run.
pub(crate) fn run(root: &Path, opts: &Options, jobs: Option<u32>) -> Result<(), Error> {
    let inputs = Inputs::load(root, opts.config.as_deref())?;
    if opts.plants {
        return plants::run(root, &inputs, jobs);
    }
    if opts.universe {
        let u = deny::universe(&inputs.sources, &deny::std_src(root)?)?;
        for c in &u.candidates {
            println!("{:?} {}", c.kind, c.path);
        }
        return Ok(());
    }
    if opts.regen {
        let (text, stale) = regenerate(root, &inputs, jobs)?;
        let path = data::data_dir().join("clippy.toml");
        fs::write(&path, &text).map_err(Error::io(&path))?;
        println!("world-lint --regen: wrote {} ({} entries)", path.display(), deny::listed_paths(&text).len());
        return if stale.is_empty() { Ok(()) } else { fail(&[("stale exclusions", stale)]) };
    }
    let mut sections: Vec<(&str, Vec<String>)> = Vec::new();
    if inputs.lane.regen {
        sections.push(("1. the deny-list is the generated one", deny_list_problems(root, &inputs, jobs)?));
    }
    sections.push(("1. every call libraries make in practice is denied", undenied(&inputs.must_deny, &inputs.shipped)));
    sections.push(("1. the sample snippets are excerpts of the list", excerpt_problems(root, &inputs)?));
    let (lint, count) = lint_problems(root, &inputs.lane.suts, jobs)?;
    println!("world-lint: world calls outside the world: {count}");
    sections.push(("2. the lint over the SUTs' production code", lint));
    let meta = metadata::resolved(&root.join("Cargo.toml"))?;
    sections.push((
        "2. the lint over the contract crates",
        contract::problems(root, &meta, &inputs.lane.contract, &inputs.lane.contract_calls, jobs)?,
    ));
    let mut refused = Vec::new();
    for sut in &inputs.lane.suts {
        refused.extend(dependency_problems(&root.join("Cargo.toml"), sut, &inputs.lane, &inputs.allow, jobs)?);
    }
    sections.push(("3. the dependency allowlist", refused));
    sections.push(("4. the source scan", scan_problems(root, &inputs, &meta)?));
    if let Some(cfg) = &inputs.lane.doors {
        let report = doors::check(root, cfg, &methods::Contract::pinned())?;
        print_doors(&report);
        sections.push(("5. every door is a pair with a case", report.problems));
    }
    if let Some(cfg) = &inputs.lane.run_process {
        sections.push(("6. the run process's own kernel calls are listed", run_calls::problems(root, cfg)?));
    }
    fail(&sections)
}

/// Prints each section and fails when any holds a problem.
///
/// # Errors
///
/// Returns [`Error::WorldLintFailed`] with the number of problems.
fn fail(sections: &[(&str, Vec<String>)]) -> Result<(), Error> {
    let mut n = 0;
    for (name, problems) in sections {
        if problems.is_empty() {
            println!("world-lint: {name}: ok");
        } else {
            println!("world-lint: {name}: {} problem(s)", problems.len());
            for p in problems {
                println!("  {p}");
            }
            n += problems.len();
        }
    }
    if n == 0 { Ok(()) } else { Err(Error::WorldLintFailed(n)) }
}

/// Returns the list regenerated from the sources, and the stale exclusions.
fn regenerate(root: &Path, inputs: &Inputs, jobs: Option<u32>) -> Result<(String, Vec<String>), Error> {
    let u = deny::universe(&inputs.sources, &deny::std_src(root)?)?;
    let (entries, stale) = deny::apply(&u, &inputs.exclusions, &inputs.sources);
    let (kept, _dropped) = clippy::oracle(root, &inputs.sources, entries, jobs)?;
    Ok((deny::render(&kept, &u.inputs, &inputs.sources.target), stale))
}

/// Returns the deny-list check's problems: the shipped list is the regenerated one, no exclusion
/// is stale, and every pin is a version `Cargo.lock` resolves.
fn deny_list_problems(root: &Path, inputs: &Inputs, jobs: Option<u32>) -> Result<Vec<String>, Error> {
    let (text, stale) = regenerate(root, inputs, jobs)?;
    let mut out: Vec<String> = deny::diff(&inputs.shipped, &text)
        .into_iter()
        .map(|d| format!("the shipped list differs from the regenerated one (run `cargo xtask world-lint --regen` after review): {d}"))
        .collect();
    out.extend(stale.into_iter().map(|s| format!("exclusion `{s}` names no export of the sources: remove it")));
    out.extend(pin_problems(root, &inputs.sources)?);
    Ok(out)
}

/// Returns one problem per walked crate whose pin is not among the versions `Cargo.lock`
/// resolves.
///
/// # Errors
///
/// Returns [`Error::Io`] when `Cargo.lock` cannot be read: a pin that cannot be compared must
/// fail the lane, not pass it.
fn pin_problems(root: &Path, sources: &Sources) -> Result<Vec<String>, Error> {
    let path = root.join("Cargo.lock");
    let lock = fs::read_to_string(&path).map_err(Error::io(&path))?;
    Ok(pins_against(&lock, sources))
}

/// Returns one problem per walked crate whose pin is not among the versions `lock` resolves.
fn pins_against(lock: &str, sources: &Sources) -> Vec<String> {
    let mut locked: Vec<(String, String)> = Vec::new();
    let mut name = None;
    for line in lock.lines() {
        if let Some(n) = line.strip_prefix("name = ") {
            name = Some(n.trim_matches('"').to_owned());
        } else if let (Some(v), Some(n)) = (line.strip_prefix("version = "), name.take()) {
            locked.push((n, v.trim_matches('"').to_owned()));
        }
    }
    sources
        .crates
        .iter()
        .filter_map(|c| {
            let versions: Vec<&str> = locked.iter().filter(|(n, _)| *n == c.name).map(|(_, v)| v.as_str()).collect();
            (!versions.is_empty() && !versions.contains(&c.version.as_str())).then(|| {
                format!(
                    "Cargo.lock resolves {} {}, sources.yaml pins {}: bump the pin and regenerate (`--regen`), so the new version's exports are denied",
                    c.name,
                    versions.join(", "),
                    c.version
                )
            })
        })
        .collect()
}

/// Returns one problem per path of `must_deny` that `list` does not deny.
fn undenied(must_deny: &[String], list: &str) -> Vec<String> {
    let listed = deny::listed_paths(list);
    must_deny
        .iter()
        .filter(|p| !listed.contains(*p))
        .map(|p| format!("`{p}` is not on the list, and libraries call it: drop the exclusion that covers it (`must_deny.yaml`)"))
        .collect()
}

/// Returns one problem per path an excerpt lists that is not on the list.
fn excerpt_problems(root: &Path, inputs: &Inputs) -> Result<Vec<String>, Error> {
    let listed = deny::listed_paths(&inputs.shipped);
    let mut out = Vec::new();
    for e in &inputs.lane.excerpts {
        let path = root.join(e);
        let text = fs::read_to_string(&path).map_err(Error::io(&path))?;
        out.extend(
            deny::listed_paths(&text)
                .into_iter()
                .filter(|p| !listed.contains(p))
                .map(|p| format!("{}: `{p}` is not on the generated list", e.display())),
        );
    }
    Ok(out)
}

/// Returns one SUT's dependency problems: each crate the allowlist refuses, and each runtime
/// crate's kernel feature on outside an adapter crate that no `nm` proof clears.
fn dependency_problems(manifest: &Path, sut: &str, lane: &Lane, allow: &[Allowed], jobs: Option<u32>) -> Result<Vec<String>, Error> {
    let graph = deps::tree(manifest, sut)?;
    let ends: Vec<String> = lane.world.iter().chain(&lane.adapters).cloned().collect();
    let mut out = deps::check(&graph, &lane.suts, &ends, allow);
    for runtime in allow.iter().filter(|a| a.class == Class::Runtime && graph.iter().any(|(_, n, _)| *n == a.package)) {
        let reaches = features::uncovered(manifest, sut, &runtime.package, &runtime.kernel_features, &ends)?;
        if reaches.is_empty() {
            continue;
        }
        let name = &runtime.package;
        let features = reaches.iter().map(|r| format!("`{}`", r.feature)).collect::<Vec<_>>().join(", ");
        if let Some(p) = lane.nm_proofs.iter().find(|p| p.sut == sut) {
            let hits = nm::proof(manifest, sut, &p.bin, &runtime.entry_points, jobs)?;
            if hits.is_empty() {
                println!(
                    "world-lint: {sut}: `{name}` with {features} outside an adapter crate: the nm proof holds (release binary `{}` instantiates none of its {} entry points)",
                    p.bin,
                    runtime.entry_points.len()
                );
            } else {
                out.push(format!(
                    "{sut}: `{name}` with {features} outside an adapter crate, and the nm proof fails: release binary `{}` instantiates {}",
                    p.bin,
                    hits.join(", ")
                ));
            }
            continue;
        }
        out.extend(reaches.into_iter().map(|r| {
            format!(
                "`{name}` feature `{}` reaches the kernel outside the world ({}): reach it through an adapter crate (`cleantest-<lib>`, listed under the lane file's `adapters:`), or prove with `nm_proofs:` that the release binary instantiates none of `{name}`'s I/O and timer entry points; {}",
                r.feature, r.via, runtime.why
            )
        }));
    }
    Ok(out)
}

/// Returns the lint's problems (clippy with the list over the SUTs: each flagged call) and the
/// count.
fn lint_problems(root: &Path, suts: &[String], jobs: Option<u32>) -> Result<(Vec<String>, String), Error> {
    let run = clippy::run(&root.join("Cargo.toml"), suts, &data::data_dir(), false, &[], jobs)?;
    let mut out: Vec<String> = run.errors.iter().map(|e| format!("{}:{}: the SUT does not build: {}", e.file, e.line, e.message)).collect();
    out.extend(run.denied.iter().map(|f| format!("{}:{}: {}", f.file, f.line, f.message)));
    let entries: BTreeSet<&str> = run.denied.iter().map(|f| f.message.as_str()).collect();
    Ok((out, format!("{} call site(s) reaching {} distinct entr(ies)", run.denied.len(), entries.len())))
}

/// Returns the source scan's problems over each SUT and each provider's `sim` module.
fn scan_problems(root: &Path, inputs: &Inputs, meta: &Value) -> Result<Vec<String>, Error> {
    let dir_of = |name: &str| -> Option<PathBuf> {
        meta["packages"]
            .as_array()?
            .iter()
            .find(|p| p["name"] == name && meta["workspace_members"].as_array().is_some_and(|m| m.contains(&p["id"])))
            .and_then(|p| Path::new(p["manifest_path"].as_str()?).parent().map(Path::to_path_buf))
    };
    let mut targets: Vec<(String, Option<String>)> = inputs.lane.suts.iter().map(|s| (s.clone(), None)).collect();
    targets.extend(inputs.lane.providers.iter().map(|p| (p.package.clone(), Some(p.module.clone()))));
    let mut out = Vec::new();
    for (package, provider_module) in targets {
        let Some(dir) = dir_of(&package) else {
            out.push(format!("{package}: not a member of the workspace"));
            continue;
        };
        let rules = scan::Rules {
            libc_symbols: inputs.libc_symbols(),
            provider_module,
        };
        out.extend(
            scan::scan_crate(&dir, &rules)?
                .into_iter()
                .map(|f| format!("{}:{}: {}", f.file.strip_prefix(root).unwrap_or(&f.file).display(), f.line, f.what)),
        );
    }
    Ok(out)
}

fn print_doors(r: &doors::Report) {
    let count = |groups: &[(String, Vec<String>)]| groups.iter().map(|(_, doors)| doors.len()).sum::<usize>();
    println!(
        "world-lint: doors: {} in the contract's table: {} covered, {} specified but not yet validated, {} served with no case yet, {} unserved as declared, {} of absent parts",
        r.doors,
        r.covered.len(),
        r.unvalidated.len(),
        count(&r.uncovered),
        count(&r.unserved),
        r.absent.iter().map(|(_, _, n)| n).sum::<usize>()
    );
    for (door, cases) in &r.unvalidated {
        println!("  specified, not yet validated: {door} (hardware-gated: {})", cases.join(", "));
    }
    for (part, why, n) in &r.absent {
        println!("  absent: {part} ({n} doors): {why}");
    }
    for (why, doors) in &r.unserved {
        println!("  unserved ({}): {why}: {}", doors.len(), doors.join(", "));
    }
    for (why, doors) in &r.uncovered {
        println!("  no case yet ({}): {why}: {}", doors.len(), doors.join(", "));
    }
    for p in &r.provided {
        println!("  provided: {p}");
    }
    if !r.admitted.is_empty() {
        println!(
            "  real calls the served doors reach that `SimKernel` admits on purpose: {}",
            r.admitted.iter().map(String::as_str).collect::<Vec<_>>().join(", ")
        );
    }
    println!(
        "  methods of the world and of the resources: {} in the contract's table, {} named by a test's `Resources:` line",
        r.resources,
        r.resources - r.resources_unnamed.len()
    );
    if !r.missing_cases.is_empty() {
        println!("  doors with no conformance case ({}): {}", r.missing_cases.len(), r.missing_cases.join(", "));
    }
}
