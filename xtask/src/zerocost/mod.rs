//! `cargo xtask zerocost`: the `#[sut]` and `#[verb]` marks and a library's site labels cost a
//! production binary nothing.
//!
//! The fixture (`xtask/fixtures/zerocost/`, a stage chain and a probe) is copied to
//! `target/zerocost/` and built in release four ways: its marks removed (`none`) or as written,
//! each without and with `cleantest-contract`' `sim`, which a workspace build unifies on. All four
//! binaries must hold the same functions with the same instructions, none a symbol the marks
//! or the world generate (`SimWorld`, a site's types or tables), none a site's name, and none a
//! constructor of forktools' (a fork server's start, or childsafe's handler install), which a
//! `Host` program that never asks for workers or a fork guard must not pay for.
//!
//! What the constructor check reads, and what it does not: the `.init_array` slots, each named
//! by the text symbol at its address (`nm`). A constructor in `.preinit_array` or the legacy
//! `.ctors`, which neither forktools crate writes, is not read; and a stripped build would name
//! its slots by bare address, which never matches, so the fixture is built unstripped. The
//! fixture is a workspace of its own, given the workspace's `Cargo.lock`, so every dependency
//! (`serde`, `libc` beside the pinned world crates) is the release the workspace builds.
//!
//! `cargo xtask zerocost --plants` builds the fixture again with each planted cost, and fails
//! unless the comparison refuses each.

mod binary;
mod fakes;
mod strip;

use std::{fs, path::Path, process::Command};

use crate::{cargo, error::Error, files::copy_dir};

/// The four builds: a name, and the fixture's features.
const BUILDS: [(&str, &[&str]); 4] = [("none", &["none"]), ("none+sim", &["none", "sim"]), ("written", &[]), ("sim", &["sim"])];

/// The fixture's site names (`src/store.rs`) and the marker `sites!` writes around them: text a
/// release binary must not hold.
const SITE_NAMES: [&str; 2] = ["zerocost.save", "worldports-sites["];

/// Words in a constructor's name that make it forktools': the fork server's start
/// (`__forkserver_start`) and childsafe's handler install (`__childsafe_install`), written into
/// the crate that invokes their macros.
const FORKTOOLS: [&str; 2] = ["forkserver", "childsafe"];

/// A cost planted in the fixture's copy, which the comparison must refuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Plant {
    /// `sim` turns on worldports' `site_tables`, so a test build's site tables reach release.
    SiteTables,
    /// The program asks for `Host`'s workers (`enable_workers!`), placing the fork server's
    /// constructor.
    Constructor,
}

/// The plants: what each is, its cost, and the refusal it must draw.
const PLANTS: [(&str, Plant, &str); 2] = [
    ("`sim` turning on `worldports/site_tables`", Plant::SiteTables, "`sim` "),
    ("a forktools constructor (`enable_workers!`)", Plant::Constructor, "runs a forktools constructor"),
];

/// Builds the fixture four ways under `<target>/zerocost/` and compares the binaries.
///
/// # Errors
///
/// Returns [`Error::ZeroCost`] with each refusal, or the error of a build that fails.
pub(crate) fn run(root: &Path, jobs: Option<u32>) -> Result<(), Error> {
    let mut refused = compare(root, None, jobs)?;
    refused.extend(fakes::run(root, jobs)?);
    if refused.is_empty() {
        println!("xtask zerocost: the four builds are the same functions and instructions, with no generated symbol, no site name and no forktools constructor; ctquote-demo links no fake");
        Ok(())
    } else {
        Err(Error::ZeroCost(refused))
    }
}

/// Builds the fixture with each plant, and fails unless the comparison refuses each.
///
/// # Errors
///
/// Returns [`Error::ZeroCost`] naming each plant the comparison passed, or the error of a build
/// that fails.
pub(crate) fn plants(root: &Path, jobs: Option<u32>) -> Result<(), Error> {
    let mut missed = Vec::new();
    for (what, plant, needle) in PLANTS {
        println!("xtask zerocost --plants: {what}");
        let refused = compare(root, Some(plant), jobs)?;
        let caught = refused.iter().any(|r| r.contains(needle));
        println!("  {} {what}: {}", if caught { "caught" } else { "MISSED" }, refused.join("; "));
        if !caught {
            missed.push(format!("the plant {what} passed"));
        }
    }
    if missed.is_empty() {
        println!("xtask zerocost --plants: every plant caught");
        Ok(())
    } else {
        Err(Error::ZeroCost(missed))
    }
}

/// Builds the fixture four ways, with `plant` applied to its copy, and returns every refusal.
fn compare(root: &Path, plant: Option<Plant>, jobs: Option<u32>) -> Result<Vec<String>, Error> {
    let work = cargo::target_dir(root).join("zerocost");
    let fixture = work.join(match plant {
        None => "fixture",
        Some(Plant::SiteTables) => "plant-site-tables",
        Some(Plant::Constructor) => "plant-constructor",
    });
    if fixture.exists() {
        fs::remove_dir_all(&fixture).map_err(Error::io(&fixture))?;
    }
    copy_dir(&root.join("xtask/fixtures/zerocost/src"), &fixture.join("src"))?;
    let traits = root.join("crates/cleantest-contract");
    let workspace = root.join("Cargo.toml");
    let pins = cargo::rooted_paths(&fs::read_to_string(&workspace).map_err(Error::io(&workspace))?, root);
    let mut manifest = manifest(&traits, &pins);
    if plant == Some(Plant::SiteTables) {
        manifest = manifest.replace(r#"sim = ["cleantest-contract/sim"]"#, r#"sim = ["cleantest-contract/sim", "worldports/site_tables"]"#);
    }
    fs::write(fixture.join("Cargo.toml"), manifest).map_err(Error::io(&fixture))?;
    // The workspace's lockfile: the fixture's other dependencies resolve to the releases the
    // workspace builds, not to whatever is newest.
    let lock = root.join("Cargo.lock");
    fs::copy(&lock, fixture.join("Cargo.lock")).map_err(Error::io(&lock))?;
    if plant == Some(Plant::Constructor) {
        let main = fixture.join("src/main.rs");
        let text = fs::read_to_string(&main).map_err(Error::io(&main))?;
        fs::write(&main, text + "\nworldports_host::enable_workers!();\n").map_err(Error::io(&main))?;
    }
    strip::write_unmarked(&fixture.join("src"))?;

    let mut seen = Vec::new();
    for (name, features) in BUILDS {
        let mut cmd = Command::new("cargo");
        cmd.args(["build", "--release", "-q"]).current_dir(&fixture).env("CARGO_TARGET_DIR", work.join("target"));
        if !features.is_empty() {
            cmd.args(["--features", &features.join(",")]);
        }
        if let Some(j) = jobs {
            cmd.args(["-j", &j.to_string()]);
        }
        println!(
            "xtask zerocost: {name}: cargo build --release{}",
            if features.is_empty() { String::new() } else { format!(" --features {}", features.join(",")) }
        );
        let status = cmd.status().map_err(|source| Error::Spawn { program: "cargo", source })?;
        if !status.success() {
            return Err(Error::LaneFailed { lane: "zerocost", status });
        }
        let path = work.join("target/release/zerocost");
        let b = binary::Binary::read(&path)?;
        let bytes = fs::read(&path).map_err(Error::io(&path))?;
        let names: Vec<&str> = SITE_NAMES.into_iter().filter(|n| bytes.windows(n.len()).any(|w| w == n.as_bytes())).collect();
        println!(
            "  {} functions; names and sizes {:016x}; instructions {:016x}; {} generated symbols; constructors: {}",
            b.functions,
            b.names_hash,
            b.code_hash,
            b.generated.len(),
            b.constructors.join(", ")
        );
        seen.push((name, b, names));
    }
    let (first, b0, _) = &seen[0];
    let mut refused = Vec::new();
    for (name, b, names) in &seen {
        if let Some(n) = names.first() {
            refused.push(format!("`{name}` holds the site name `{n}`"));
        }
        if (b.names_hash, b.code_hash) != (b0.names_hash, b0.code_hash) {
            refused.push(format!("`{name}` differs from `{first}`"));
        }
        if let Some(sym) = b.generated.first() {
            refused.push(format!("`{name}` holds {} generated symbols, the first `{sym}`", b.generated.len()));
        }
        if let Some(c) = b.constructors.iter().find(|c| FORKTOOLS.iter().any(|w| c.contains(w))) {
            refused.push(format!("`{name}` runs a forktools constructor before `main`: `{c}`"));
        }
    }
    Ok(refused)
}

/// The fixture's manifest: the contract by path, and worldports at the workspace's own pins (its
/// `worldports` and `worldports-host` lines), so the fixture builds the release the workspace pins.
fn manifest(traits: &Path, workspace: &str) -> String {
    let pin = |name: &str| workspace.lines().find(|l| l.starts_with(&format!("{name} = "))).map(str::to_owned).unwrap_or_default();
    let worldports = pin("worldports").replace("default-features = false", r#"features = ["std", "macros"]"#);
    format!(
        r#"[package]
name = "zerocost"
version = "0.0.0"
edition = "2024"
publish = false

[workspace]

[features]
default = ["device"]
device = []
none = []
sim = ["cleantest-contract/sim"]

[dependencies]
cleantest-contract = {{ path = "{}" }}
serde = {{ version = "1", features = ["derive"] }}
{worldports}
{}

[profile.release]
codegen-units = 1
"#,
        traits.display(),
        pin("worldports-host"),
    )
}

#[cfg(test)]
mod tests;
