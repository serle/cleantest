//! The world-only fixture's link check: a library on `worldports` and `worldports-host`, with
//! cleantest a dev-dependency only, links the world and nothing of cleantest.
//!
//! Three readings of `tests/runner/fixtures/worldonly`, each of which can refuse it:
//! - its production graph (`cargo tree -e normal,build --target all`, default features: what it
//!   links and what its build scripts run, on every target) holds `worldports` and no crate
//!   carrying the workspace's prefix, the contract included;
//! - the features that graph turns on hold no `site_tables` on `worldports`, which belongs to a
//!   simulator's test build only;
//! - its release library and its release binary, read with `nm`, hold no symbol of cleantest's
//!   and no site table, and the binary's bytes hold none of the fixture's site names. The binary
//!   must list `main`, so a stripped build, which `nm` reads as empty, cannot pass unread.
//!
//! The graph is read with the package selected alone, so a dev-dependency's features (cleantest
//! turns on `site_tables`) are not unified into it, as they are not in a production build.
//!
//! `cargo xtask prod-graph --plants` copies the fixture into a workspace of its own under
//! `<target>/prod-graph/`, given the workspace's manifest and `Cargo.lock`, plants one cost in the
//! copy, runs the same check, and fails unless the check refuses it.

use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use crate::{
    cargo,
    error::{Error, ProdGraphError},
    files::copy_dir,
};

/// The fixture's package.
const FIXTURE: &str = "worldonly";
/// Where the fixture lives in the workspace.
const FIXTURE_DIR: &str = "tests/runner/fixtures/worldonly";

/// The kinds of symbol (each a name, and words compared without case) a world-only release must
/// not hold: a cleantest crate's code, and the link section `sites!` joins under `site_tables`.
const SYMBOL_KINDS: [(&str, &[&str]); 2] = [("naming cleantest", &["cleantest"]), ("of a site table", &["site_tables", "worldports_sites", "linkme"])];

/// The fixture's site names (`src/lib.rs`): text only a linked site table carries into a binary.
const SITE_NAMES: [&str; 2] = ["quotes.record", "quotes.seal"];

/// A cost planted in the fixture's copy, which the check must refuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plant {
    /// The library takes the runner as a normal dependency, and its program calls into it.
    Runner,
    /// The library's normal `worldports` dependency turns on `site_tables`.
    SiteTables,
    /// The contract is a dependency on another target only (`cfg(target_arch = "aarch64")`).
    OtherTarget,
    /// The library's build script depends on the runner.
    BuildScript,
    /// The release profile strips the binary, so `nm` reads no symbol from it.
    Stripped,
}

/// The plants: what each is, and the refusals it must draw, every one of them.
const PLANTS: [(&str, Plant, &[&str]); 5] = [
    (
        "a normal dependency on the runner (`cleantest`), called from the program",
        Plant::Runner,
        &["graph holds `cleantest v", "symbol(s) naming cleantest"],
    ),
    (
        "`worldports/site_tables` in the normal dependency",
        Plant::SiteTables,
        &["turns on `site_tables`", "release library holds", "symbol(s) of a site table", "site name"],
    ),
    (
        "`cleantest-contract` under `cfg(target_arch = \"aarch64\")`",
        Plant::OtherTarget,
        &["graph holds `cleantest-contract v"],
    ),
    ("the runner (`cleantest`) as a build-dependency", Plant::BuildScript, &["graph holds `cleantest v"]),
    ("a stripped release binary", Plant::Stripped, &["release binary lists no `main`"]),
];

/// Checks the fixture where it lives in the workspace.
///
/// # Errors
///
/// Returns [`ProdGraphError::WorldOnly`] with each refusal, or the error of a command that fails.
pub(crate) fn run(root: &Path, prefix: &str, jobs: Option<u32>) -> Result<(), Error> {
    let refused = check(root, &cargo::target_dir(root), prefix, jobs)?;
    if refused.is_empty() {
        println!(
            "prod-graph: {FIXTURE}: worldports in the production graph (normal and build edges, every target), no `{prefix}*` crate, no `site_tables`; its release library and binary hold no cleantest symbol and no site table, the binary lists `main` and holds no site name"
        );
        Ok(())
    } else {
        Err(ProdGraphError::WorldOnly(refused).into())
    }
}

/// Checks a copy of the fixture with each plant, and fails unless the check refuses each.
///
/// # Errors
///
/// Returns [`ProdGraphError::PlantsMissed`] naming each plant the check passed, or the error of
/// a copy or a command that fails.
pub(crate) fn plants(root: &Path, prefix: &str, jobs: Option<u32>) -> Result<(), Error> {
    let work = cargo::target_dir(root).join("prod-graph");
    let mut missed = Vec::new();
    for (what, plant, needles) in PLANTS {
        println!("xtask prod-graph --plants: {what}");
        let copy = planted_copy(root, &work, plant)?;
        let refused = check(&copy, &work.join("target"), prefix, jobs)?;
        let caught = needles.iter().all(|n| refused.iter().any(|r| r.contains(n)));
        println!("  {} {what}: {}", if caught { "caught" } else { "MISSED" }, refused.join("; "));
        if !caught {
            missed.push((*what).to_owned());
        }
    }
    if missed.is_empty() {
        println!("xtask prod-graph --plants: every plant caught");
        Ok(())
    } else {
        Err(ProdGraphError::PlantsMissed(missed).into())
    }
}

/// Reads the fixture in the workspace at `root`, building into `target`, and returns every
/// refusal.
fn check(root: &Path, target: &Path, prefix: &str, jobs: Option<u32>) -> Result<Vec<String>, Error> {
    let tree = cargo_tree(root, target)?;
    println!("prod-graph: {FIXTURE}: {} crates: {}", tree.len(), tree.join(", "));
    let mut refused = graph_refusals(&tree, prefix);
    let release = build(root, target, jobs)?;
    for (artefact, path) in [("release library", release.join(format!("lib{FIXTURE}.rlib"))), ("release binary", release.join(FIXTURE))] {
        let symbols = nm(&path)?;
        if artefact == "release binary" && !lists_main(&symbols) {
            refused.push("its release binary lists no `main`: it is stripped, so `nm` cannot read it".to_owned());
        }
        for (kind, words) in SYMBOL_KINDS {
            let found = symbols_with(&symbols, words);
            if let Some(first) = found.first() {
                refused.push(format!("its {artefact} holds {} symbol(s) {kind}, the first `{first}`", found.len()));
            }
        }
    }
    let bin = release.join(FIXTURE);
    let bytes = fs::read(&bin).map_err(Error::io(&bin))?;
    for name in SITE_NAMES.into_iter().filter(|n| bytes.windows(n.len()).any(|w| w == n.as_bytes())) {
        refused.push(format!("its release binary holds the site name `{name}`"));
    }
    Ok(refused)
}

/// Returns the refusals a world-only graph draws, each line `name vX.Y.Z [features]` as
/// `cargo tree --format "{p} [{f}]"` writes it: no `worldports`, a crate carrying `prefix` (the
/// contract included), a crate any production graph bans, or `worldports` with `site_tables` on.
pub(crate) fn graph_refusals(tree: &[String], prefix: &str) -> Vec<String> {
    let name = |l: &str| l.split_whitespace().next().unwrap_or_default().to_owned();
    let banned = super::banned_crates(tree, prefix);
    let mut refused: Vec<String> = tree
        .iter()
        .filter(|l| {
            let n = name(l);
            n == prefix || n.starts_with(&format!("{prefix}-")) || banned.contains(&l.as_str())
        })
        .map(|l| format!("the production graph holds `{}`", l.split(" [").next().unwrap_or(l)))
        .collect();
    let worldports: Vec<&String> = tree.iter().filter(|l| name(l) == "worldports").collect();
    if worldports.is_empty() {
        refused.push("the production graph holds no `worldports`".to_owned());
    }
    if worldports.iter().any(|l| features(l).contains(&"site_tables")) {
        refused.push("the production graph turns on `site_tables` on `worldports`".to_owned());
    }
    refused
}

/// The features of one `name vX.Y.Z [a,b]` line.
fn features(line: &str) -> Vec<&str> {
    line.rsplit_once(" [")
        .and_then(|(_, f)| f.strip_suffix(']'))
        .map(|f| f.split(',').filter(|s| !s.is_empty()).collect())
        .unwrap_or_default()
}

/// Returns the symbols of an `nm -C` listing whose name holds any of `words`, compared without
/// case.
pub(crate) fn symbols_with<'n>(nm: &'n str, words: &[&str]) -> Vec<&'n str> {
    nm.lines().filter_map(symbol_name).filter(|name| words.iter().any(|w| name.to_ascii_lowercase().contains(w))).collect()
}

/// Returns whether an `nm` listing names `main`: a stripped binary's listing is empty, and any
/// check of its symbols would pass unread.
pub(crate) fn lists_main(nm: &str) -> bool {
    nm.lines().filter_map(symbol_name).any(|n| n == "main")
}

/// The name of one `nm` line: `address kind name`, or `kind name` for an undefined symbol. An
/// archive member's header (`member.o:`) and a blank line have none.
fn symbol_name(line: &str) -> Option<&str> {
    let mut rest = line.trim_start();
    if let Some((address, after)) = rest.split_once(' ')
        && address.len() > 1
        && address.chars().all(|c| c.is_ascii_hexdigit())
    {
        rest = after;
    }
    let (kind, name) = rest.split_once(' ')?;
    (kind.len() == 1).then_some(name)
}

/// The fixture's production graph (normal and build edges, every target) with its features,
/// one line per crate, sorted and deduplicated.
fn cargo_tree(root: &Path, target: &Path) -> Result<Vec<String>, Error> {
    let args = ["tree", "-e", "normal,build", "--target", "all", "-p", FIXTURE, "--prefix", "none", "--format", "{p} [{f}]"];
    println!("xtask prod-graph: cargo {}", args.join(" "));
    let out = Command::new("cargo")
        .args(args)
        .current_dir(root)
        .env("CARGO_TARGET_DIR", target)
        .output()
        .map_err(|source| Error::Spawn { program: "cargo", source })?;
    if !out.status.success() {
        return Err(Error::LaneFailed {
            lane: "prod-graph",
            status: out.status,
        });
    }
    let mut crates: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().map(|l| l.trim_end_matches(" (*)").to_owned()).collect();
    crates.sort_unstable();
    crates.dedup();
    Ok(crates)
}

/// Builds the fixture in release and returns the directory its artefacts are in.
fn build(root: &Path, target: &Path, jobs: Option<u32>) -> Result<PathBuf, Error> {
    let mut cmd = Command::new("cargo");
    cmd.args(["build", "--release", "-q", "-p", FIXTURE]).current_dir(root).env("CARGO_TARGET_DIR", target);
    if let Some(j) = jobs {
        cmd.args(["-j", &j.to_string()]);
    }
    println!("xtask prod-graph: {FIXTURE}: cargo build --release");
    let status = cmd.status().map_err(|source| Error::Spawn { program: "cargo", source })?;
    if !status.success() {
        return Err(Error::LaneFailed { lane: "prod-graph", status });
    }
    Ok(target.join("release"))
}

/// The demangled symbols of `path`, defined and undefined: an rlib's references to another
/// crate's code are undefined symbols in its objects.
fn nm(path: &Path) -> Result<String, Error> {
    let out = Command::new("nm").arg("-C").arg(path).output().map_err(|source| Error::Spawn { program: "nm", source })?;
    if !out.status.success() {
        return Err(Error::LaneFailed {
            lane: "prod-graph",
            status: out.status,
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Writes a workspace of the fixture alone under `work/<plant>/`, with `plant` applied, and
/// returns its root. The workspace's own manifest stands as the copy's, with its members
/// narrowed to the fixture, so the fixture inherits the same pins, lints and lockfile.
fn planted_copy(root: &Path, work: &Path, plant: Plant) -> Result<PathBuf, Error> {
    let copy = work.join(match plant {
        Plant::Runner => "plant-runner",
        Plant::SiteTables => "plant-site-tables",
        Plant::OtherTarget => "plant-other-target",
        Plant::BuildScript => "plant-build-script",
        Plant::Stripped => "plant-stripped",
    });
    if copy.exists() {
        fs::remove_dir_all(&copy).map_err(Error::io(&copy))?;
    }
    let crate_dir = copy.join(FIXTURE);
    copy_dir(&root.join(FIXTURE_DIR), &crate_dir)?;

    let workspace = root.join("Cargo.toml");
    let text = cargo::rooted_paths(&fs::read_to_string(&workspace).map_err(Error::io(&workspace))?, root);
    let members = text.lines().find(|l| l.starts_with("members = ")).ok_or_else(|| ProdGraphError::NoMembers(workspace.clone()))?;
    // The copy uses few of the workspace's dependencies and none of its package fields; cargo's
    // notes on the rest would bury the lane's own lines.
    let mut narrowed =
        text.replace(members, &format!("members = [\"{FIXTURE}\"]")) + "\n[workspace.lints.cargo]\nunused_workspace_dependencies = \"allow\"\nunused_workspace_package_fields = \"allow\"\n";
    if plant == Plant::Stripped {
        narrowed.push_str("\n[profile.release]\nstrip = true\n");
    }
    fs::write(copy.join("Cargo.toml"), narrowed).map_err(Error::io(&copy))?;
    let lock = root.join("Cargo.lock");
    fs::copy(&lock, copy.join("Cargo.lock")).map_err(Error::io(&lock))?;

    let runner = root.join("crates/cleantest");
    let manifest = crate_dir.join("Cargo.toml");
    let mut text = fs::read_to_string(&manifest)
        .map_err(Error::io(&manifest))?
        .replace("../../../../crates/cleantest", &runner.display().to_string());
    match plant {
        Plant::Runner => {
            text = text.replace("[dependencies]\n", &format!("[dependencies]\ncleantest = {{ path = \"{}\" }}\n", runner.display()));
            let main = crate_dir.join("src/main.rs");
            let program = fs::read_to_string(&main).map_err(Error::io(&main))?;
            let planted = program.replacen(
                "fn main() -> io::Result<()> {\n",
                "fn main() -> io::Result<()> {\n    std::hint::black_box(cleantest::prelude::m::contains_substring(\"SPX\"));\n",
                1,
            );
            fs::write(&main, planted).map_err(Error::io(&main))?;
        }
        Plant::SiteTables => text = text.replace(r#"features = ["std", "macros"]"#, r#"features = ["std", "macros", "site_tables"]"#),
        Plant::OtherTarget => {
            let contract = root.join("crates/cleantest-contract");
            text.push_str(&format!(
                "\n[target.'cfg(target_arch = \"aarch64\")'.dependencies]\ncleantest-contract = {{ path = \"{}\" }}\n",
                contract.display()
            ));
        }
        Plant::BuildScript => {
            text.push_str(&format!("\n[build-dependencies]\ncleantest = {{ path = \"{}\" }}\n", runner.display()));
            let script = crate_dir.join("build.rs");
            fs::write(&script, "fn main() {\n    std::hint::black_box(cleantest::prelude::m::contains_substring(\"SPX\"));\n}\n").map_err(Error::io(&script))?;
        }
        Plant::Stripped => {}
    }
    fs::write(&manifest, text).map_err(Error::io(&manifest))?;
    Ok(copy)
}
