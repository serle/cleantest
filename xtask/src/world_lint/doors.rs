//! The door-pair check: every world door has its `SimWorld` answer and at least
//! one conformance case, or is named in the world's declaration with the reason it has not. The
//! production world's side is the contract's own: worldports' lanes pair each door with `Host`.
//!
//! **The doors** are the rows of the contract's method table (`methods.rs`): every method of
//! every part's trait, named `<part>.<method>` (`os.mmap_anon`), with what the trait gives a
//! world that leaves it out. The table is worldports' own data for the release this workspace
//! builds on, so no list of the contract's methods is kept here, and a method a later release
//! adds is a door the day the pin moves. The catalogue's entries are cross-checked against it.
//!
//! **Whose a part is** is read from the test world's `impl World`: the type it names for the
//! part is its own (an `impl <Trait> for <Type>` in the part's files), `Host`'s part over the
//! world's kernel (`LibcRandom<SimKernel>`), or the contract's stand-in (`NoProcesses`), which
//! makes the part absent: none of its doors is served, and the declaration says why.
//!
//! **A door is paired** when the test world answers it, in one of two ways:
//! - *its own answer*: the method written in the part's own type, as a model;
//! - *a pass-through*: `Host`'s typed call run over the world's kernel, either a method that
//!   forwards to the host part its type wraps (`sim_source.rs` says what a forward is) or a
//!   method of a part that is `Host`'s whole. A pass-through is paired only when every real
//!   call it may make (`RAW_CALLS`, by the door's entry) is a `Kernel` method the world's kernel
//!   writes or a call its `ADMITTED` list lets through on purpose (or its `NEVER_REACHED` list
//!   says the part answers first), and the kernel writes the
//!   `enter` and `leave` hooks. Any other real call is refused when it is made, so the door
//!   fails and the report names the call. A pass-through of a call a kernel is told of that has
//!   no `RAW_CALLS` row fails too: the host makes it past the kernel.
//!
//! A door the world's type leaves out is paired only when the trait's default is a body that
//! answers from other doors, which is reported as provided. A door left to the default that
//! answers `ErrorKind::Unsupported`, or written as a refusal, is not served: it fails unless the
//! declaration names it.
//!
//! **The declaration** (`served.yaml`, beside the test world) is the world's own statement of
//! what it does not serve: `absent:` parts, `unserved:` calls and `uncovered:` calls (served,
//! with no case yet), each call named, each group with its reason. It is held to the source
//! both ways: a call the source does not serve and the declaration does not name fails, and so
//! does a named call that is answered, a named call with a case, or a name that is no door. The
//! conformance run reads the same file and holds the running world to it.
//!
//! **A case** is one of two things. A test function, or the generic check a dual pair of tests
//! runs on `Host` and on `SimWorld`, in the cases' files names the doors it checks in a doc
//! line of its own, ``/// Doors: `os.mmap_anon`, `os.munmap`.`` (comma-separated, each
//! backticked or bare, the trailing period optional). And each case of the conformance suite's
//! own list covers every call the suite measured it to make, when the declaration serves all
//! the calls it requires and the case can run on the world (it does not fork, does not wait on
//! a clock that does not move, and takes no probe from its caller). A case
//! gated on hardware (a `cfg` or `cfg_attr` naming the `test_hw` feature, or an `ignore` whose
//! reason says "hardware") is *specified, not yet validated*: reported, never counted as
//! covered, and not a failure. A case that names a door the table lacks fails (a misspelt door
//! would hide a missing case).
//!
//! **A resource's method** (a mapping's `zero`, a fork guard's `check`, `World`'s own `cached`) is
//! no door: no kernel is told of it. The contract lists those too, and a test names the ones it
//! checks in a ``/// Resources: `mapping.zero`.`` line. A name there that is no such method
//! fails; how many are named is reported and is no failure.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use super::{
    data::{self, DoorsConfig, Group, Served},
    methods::{Contract, Given, Listed, Method},
    sim_source::{self, Cases, Methods},
};
use crate::error::Error;

/// What the check found for every door.
#[derive(Debug, Default)]
pub(crate) struct Report {
    /// How many doors the contract's table has.
    pub(crate) doors: usize,
    /// Doors with an answer and a case that runs.
    pub(crate) covered: Vec<String>,
    /// Doors whose only cases are hardware-gated: (door, cases).
    pub(crate) unvalidated: Vec<(String, Vec<String>)>,
    /// Doors the world answers through the trait's provided method.
    pub(crate) provided: Vec<String>,
    /// Doors the declaration says are not served, by its groups: (why, doors).
    pub(crate) unserved: Vec<(String, Vec<String>)>,
    /// Doors the declaration says have no case yet, by its groups: (why, doors).
    pub(crate) uncovered: Vec<(String, Vec<String>)>,
    /// Absent parts: (part, why, how many doors).
    pub(crate) absent: Vec<(String, String, usize)>,
    /// The real calls served doors reach that the kernel admits on purpose.
    pub(crate) admitted: BTreeSet<String>,
    /// Failures.
    pub(crate) problems: Vec<String>,
    /// Doors missing a case (a subset of `problems`, listed apart so the missing cases read at a
    /// glance).
    pub(crate) missing_cases: Vec<String>,
    /// How many methods of `World` and of the resources the contract's table has.
    pub(crate) resources: usize,
    /// Those of them no test's `Resources:` line names.
    pub(crate) resources_unnamed: Vec<String>,
}

/// Whose a part is in the test world.
enum Side {
    /// Its own type's: the methods it writes.
    Own(Methods),
    /// `Host`'s part over the world's kernel, handed out whole.
    Host,
    /// The contract's stand-in: the world has no such part.
    Absent,
    /// Not found: every door of the part misses its answer.
    Unknown,
}

/// The world's kernel: what a pass-through's real calls are checked against.
struct Kernel {
    /// The type's name (`SimKernel`), which a host part handed out whole runs over.
    name: String,
    /// The `Kernel` methods it writes.
    own: BTreeSet<String>,
    /// The real calls it admits on purpose, by name.
    admitted: BTreeSet<String>,
}

/// The hooks every typed call makes.
const HOOKS: [&str; 2] = ["enter", "leave"];

/// How the test world answers one door.
#[derive(Debug, PartialEq, Eq)]
enum Answer {
    /// Its own answer, or a pass-through whose real calls are all the kernel's or admitted.
    Paired,
    /// The trait's provided body.
    Provided,
    /// Left to the contract's `Unsupported` default.
    Unsupported,
    /// Written, as a refusal.
    Refuses,
    /// No answer, and no default.
    Missing,
    /// A pass-through reaching these real calls, which the kernel neither writes nor admits.
    Unmodelled(Vec<String>),
    /// A pass-through of a call a kernel is told of, with no `RAW_CALLS` row: the host makes it
    /// past the kernel.
    Bypasses,
}

/// Runs the check from the workspace root against `contract`.
///
/// # Errors
///
/// Returns an error when a source or the declaration does not read or parse.
pub(crate) fn check(root: &Path, cfg: &DoorsConfig, contract: &Contract) -> Result<Report, Error> {
    let sim_src = root.join(&cfg.sim_src);
    let served: Served = data::load(&root.join(&cfg.served))?;
    let mut report = Report {
        doors: contract.methods.len(),
        ..Report::default()
    };
    let kernel = kernel(&sim_src, cfg, contract)?;
    let sides = sides(&sim_src, cfg, contract, kernel.as_ref(), &mut report.problems)?;
    declared_parts(&served, &sides, contract, &mut report);
    for entry in contract.catalogue.iter().filter(|e| contract.method(e).is_none()) {
        report.problems.push(format!("the catalogue names `{entry}`, which no part's trait has"));
    }
    let absent = |door: &str| matches!(sides.get(door.split_once('.').map_or(door, |(p, _)| p)), Some(Side::Absent));
    let unserved = declared("unserved", &served.unserved, contract, &absent, &mut report.problems);
    let uncovered = declared("uncovered", &served.uncovered, contract, &absent, &mut report.problems);
    let cases = all_cases(root, cfg, contract, &served, &unserved, &absent, &mut report.problems)?;
    let mut not_served: BTreeSet<&str> = BTreeSet::new();
    let mut no_case: BTreeSet<&str> = BTreeSet::new();
    for m in &contract.methods {
        let door = m.entry.as_str();
        let Some(side) = sides.get(m.part()) else { continue };
        if matches!(side, Side::Absent) {
            continue;
        }
        let answer = answer(m, side, contract, kernel.as_ref(), &mut report.admitted);
        let named = unserved.contains_key(door);
        let mut missing = Vec::new();
        let mut is_served = false;
        match answer {
            Answer::Paired if named => report.problems.push(format!("{door}: declared unserved, but answered: drop it from `unserved:`")),
            Answer::Paired => is_served = true,
            Answer::Provided | Answer::Unsupported | Answer::Refuses if named => {
                not_served.insert(door);
            }
            Answer::Provided => {
                is_served = true;
                report.provided.push(format!("{door} (its `SimWorld` answer is the trait's provided method)"));
            }
            Answer::Unsupported => missing.push("its `SimWorld` answer (it is left to the contract's `Unsupported`)".to_owned()),
            Answer::Refuses => missing.push("its `SimWorld` answer (the method it writes only answers `Unsupported`)".to_owned()),
            Answer::Missing => missing.push("its `SimWorld` answer".to_owned()),
            Answer::Bypasses => missing.push("its `SimWorld` answer (it forwards to the host part, whose call has no `RAW_CALLS` row: the host makes it past `SimKernel`)".to_owned()),
            Answer::Unmodelled(calls) => missing.push(format!(
                "its `SimWorld` answer (its pass-through reaches {}, which `SimKernel` neither writes nor admits)",
                calls.iter().map(|m| format!("`Kernel::{m}`")).collect::<Vec<_>>().join(", ")
            )),
        }
        let runs: Vec<&(String, bool, String)> = cases.get(door).map(|v| v.iter().collect()).unwrap_or_default();
        if not_served.contains(door) {
            if uncovered.contains_key(door) {
                report
                    .problems
                    .push(format!("{door}: declared unserved and uncovered: an unserved door needs no case, drop it from `uncovered:`"));
            }
            continue;
        }
        let waived = uncovered.contains_key(door);
        if runs.is_empty() && !waived {
            missing.push("a conformance case".to_owned());
            report.missing_cases.push(door.to_owned());
        }
        if !runs.is_empty() && waived {
            report.problems.push(format!("{door}: declared uncovered, but a case names it: drop it from `uncovered:`"));
        }
        if !missing.is_empty() {
            report.problems.push(format!("{door}: missing {}", missing.join(", ")));
        } else if !is_served {
            // Answered, and wrongly declared: reported above.
        } else if runs.is_empty() {
            no_case.insert(door);
        } else if runs.iter().any(|(_, hw, _)| !hw) {
            report.covered.push(door.to_owned());
        } else {
            report.unvalidated.push((door.to_owned(), runs.iter().map(|(name, _, _)| name.clone()).collect()));
        }
    }
    let named = sim_source::resource_lines(&cfg.cases.iter().map(|c| root.join(c)).collect::<Vec<_>>())?;
    for (name, file) in named.iter().filter(|(name, _)| !contract.resources.contains(name)) {
        report
            .problems
            .push(format!("{file}: a `Resources:` line names `{name}`, which is no method of the world or of a resource"));
    }
    report.resources = contract.resources.len();
    report.resources_unnamed = contract.resources.iter().filter(|r| !named.iter().any(|(name, _)| name == *r)).cloned().collect();
    report.unserved = grouped(&served.unserved, &not_served);
    report.uncovered = grouped(&served.uncovered, &no_case);
    report.provided.sort();
    Ok(report)
}

/// The declaration's groups, each with the doors of it in `kept`.
fn grouped(groups: &[Group], kept: &BTreeSet<&str>) -> Vec<(String, Vec<String>)> {
    groups
        .iter()
        .map(|g| (g.why.clone(), g.doors.iter().filter(|d| kept.contains(d.as_str())).cloned().collect::<Vec<_>>()))
        .filter(|(_, doors)| !doors.is_empty())
        .collect()
}

/// Reads the world's kernel, or `None` for a world configured with none.
fn kernel(sim_src: &Path, cfg: &DoorsConfig, contract: &Contract) -> Result<Option<Kernel>, Error> {
    if cfg.kernel.is_empty() {
        return Ok(None);
    }
    let impls = sim_source::impl_methods(sim_src, &cfg.kernel, "Kernel")?;
    Ok(Some(Kernel {
        name: impls.keys().next().cloned().unwrap_or_default(),
        own: impls.into_values().flat_map(Methods::into_keys).collect(),
        admitted: sim_source::admitted(sim_src, &cfg.kernel)?.iter().map(|v| contract.raw_name(v).to_owned()).collect(),
    }))
}

/// Decides whose each part is, from the type the world's `impl World` names for it.
fn sides<'c>(sim_src: &Path, cfg: &DoorsConfig, contract: &'c Contract, kernel: Option<&Kernel>, problems: &mut Vec<String>) -> Result<BTreeMap<&'c str, Side>, Error> {
    let world = sim_source::world_types(&sim_src.join(&cfg.world))?;
    for p in cfg.parts.iter().filter(|p| !contract.parts.iter().any(|c| c.part == p.part)) {
        problems.push(format!("`parts:` names `{}`, which is no part of the contract", p.part));
    }
    let mut out = BTreeMap::new();
    for part in &contract.parts {
        let (name, trait_name) = (part.part.as_str(), part.trait_name.as_str());
        let files = cfg.parts.iter().find(|p| p.part == name).map_or(&[][..], |p| &p.sim[..]);
        let side = match world.get(trait_name) {
            None => {
                problems.push(format!("{}: no `impl World` there names a type for `{trait_name}`", cfg.world.display()));
                Side::Unknown
            }
            Some(named) if named.name == format!("No{trait_name}") => Side::Absent,
            Some(named) => match sim_source::impl_methods(sim_src, files, trait_name)?.remove(&named.name) {
                Some(methods) => Side::Own(methods),
                None if kernel.is_some_and(|k| !k.name.is_empty() && named.text.contains(&k.name)) => Side::Host,
                None => {
                    problems.push(format!(
                        "the world's `{trait_name}` is `{}`: the files of `{name}` under `parts:` hold no `impl {trait_name} for {}`, and it is not `Host`'s part over the world's kernel",
                        named.text, named.name
                    ));
                    Side::Unknown
                }
            },
        };
        out.insert(name, side);
    }
    Ok(out)
}

/// Holds the declaration's `absent:` to the parts the world's `impl World` leaves to a stand-in.
fn declared_parts(served: &Served, sides: &BTreeMap<&str, Side>, contract: &Contract, report: &mut Report) {
    for (part, side) in sides {
        let why = served.absent.iter().find(|a| a.part == *part);
        match (side, why) {
            (Side::Absent, Some(a)) => report.absent.push((a.part.clone(), a.why.clone(), contract.methods.iter().filter(|m| m.part() == *part).count())),
            (Side::Absent, None) => report
                .problems
                .push(format!("{part}: the world names the contract's stand-in for it: say why under `absent:` in its declaration")),
            (_, Some(_)) => report.problems.push(format!("{part}: declared absent, but the world names a part for it: drop it from `absent:`")),
            (_, None) => {}
        }
    }
    for a in served.absent.iter().filter(|a| !sides.contains_key(a.part.as_str())) {
        report.problems.push(format!("`absent:` names `{}`, which is no part of the contract", a.part));
    }
}

/// The doors a list of the declaration names, each with its group's reason. A name that is no
/// door, a door named twice and a door of an absent part are problems.
fn declared<'s>(list: &str, groups: &'s [Group], contract: &Contract, absent: &dyn Fn(&str) -> bool, problems: &mut Vec<String>) -> BTreeMap<&'s str, &'s str> {
    let mut out = BTreeMap::new();
    for g in groups {
        if g.why.trim().is_empty() {
            problems.push(format!("`{list}:` has a group with no reason ({})", g.doors.join(", ")));
        }
        for door in &g.doors {
            if contract.method(door).is_none() {
                problems.push(format!("`{list}:` names `{door}`, which is no door"));
            } else if absent(door) {
                problems.push(format!("`{list}:` names `{door}`, a door of an absent part: `absent:` already says so"));
            } else if out.insert(door.as_str(), g.why.as_str()).is_some() {
                problems.push(format!("`{list}:` names `{door}` twice"));
            }
        }
    }
    out
}

/// Every case: the cases' files' `Doors:` lines, and the conformance suite's listed cases the
/// declaration serves and the world can run.
fn all_cases(root: &Path, cfg: &DoorsConfig, contract: &Contract, served: &Served, unserved: &BTreeMap<&str, &str>, absent: &dyn Fn(&str) -> bool, problems: &mut Vec<String>) -> Result<Cases, Error> {
    let mut cases = sim_source::cases(&cfg.cases.iter().map(|c| root.join(c)).collect::<Vec<_>>())?;
    for (door, (_, _, file)) in cases.iter().flat_map(|(d, v)| v.iter().map(move |c| (d, c))) {
        if contract.method(door).is_none() {
            problems.push(format!("{file}: a case names `{door}`, which is no door"));
        }
    }
    let runs_here = |case: &Listed| !case.forks && !case.probe && (served.clock_moves || !case.waits) && case.requires.iter().all(|call| !absent(call) && !unserved.contains_key(call.as_str()));
    for name in served.unserved.iter().flat_map(|g| &g.suite) {
        problems.push(format!("`unserved:` names the suite's case `{name}`: an unserved door needs no case"));
    }
    for name in served.uncovered.iter().flat_map(|g| &g.suite) {
        match contract.listed.iter().find(|c| c.name == *name) {
            None => problems.push(format!("`uncovered:` names `{name}`, which is no case of the contract's suite")),
            Some(case) if !runs_here(case) => problems.push(format!(
                "`uncovered:` names the suite's case `{name}`, which is not run on this world or needs a call it does not serve"
            )),
            Some(_) => {}
        }
    }
    for case in &contract.listed {
        if !runs_here(case) {
            continue;
        }
        let made: BTreeSet<&String> = case.requires.iter().chain(&case.exercises).collect();
        for call in made {
            cases
                .entry(call.clone())
                .or_default()
                .push((format!("conformance::{}", case.name), false, "the conformance suite".to_owned()));
        }
    }
    Ok(cases)
}

/// Decides how the test world answers `m`, a door of a part that is `side`'s. The real calls a
/// pass-through reaches that the kernel admits on purpose are added to `admitted`.
fn answer(m: &Method, side: &Side, contract: &Contract, kernel: Option<&Kernel>, admitted: &mut BTreeSet<String>) -> Answer {
    let mut through_host = || -> Answer {
        let Some(k) = kernel else { return Answer::Paired };
        match contract.raw_calls.get(&m.entry) {
            // A method no kernel is told of makes no real call (a lock's constructor).
            None if contract.is_told(&m.entry) => Answer::Bypasses,
            None => Answer::Paired,
            Some(calls) => {
                let mut refused: Vec<String> = calls.iter().filter(|c| !k.own.contains(*c) && !k.admitted.contains(*c)).cloned().collect();
                refused.extend(HOOKS.iter().filter(|h| !k.own.contains(**h)).map(|h| (*h).to_owned()));
                admitted.extend(calls.iter().filter(|c| !k.own.contains(*c) && k.admitted.contains(*c)).cloned());
                if refused.is_empty() { Answer::Paired } else { Answer::Unmodelled(refused) }
            }
        }
    };
    match side {
        Side::Unknown | Side::Absent => Answer::Missing,
        Side::Host => through_host(),
        Side::Own(methods) => match methods.get(m.name()) {
            Some(w) if w.refuses => Answer::Refuses,
            Some(w) if w.forwards => through_host(),
            Some(_) => Answer::Paired,
            None => match m.given {
                Given::Required => Answer::Missing,
                Given::Unsupported => Answer::Unsupported,
                Given::Provided => Answer::Provided,
            },
        },
    }
}
