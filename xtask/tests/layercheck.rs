//! `cargo xtask layercheck` end to end: planted workspaces on disk, read through `cargo metadata`.

use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const ROOT_MANIFEST: &str = r#"[workspace]
resolver = "3"
members = ["crates/*"]

[workspace.metadata.cleantest]
prefix = "planted"
tiers = [
    { name = "contract", owns = "the production face" },
    { name = "runner", owns = "the runner" },
]
"#;

/// Writes a workspace with a `traits` crate (contract) and a `runner` crate (runner), each with
/// the dependency lines given.
fn plant(name: &str, traits_deps: &str, runner_deps: &str) -> PathBuf {
    let root = Path::new(env!("CARGO_TARGET_TMPDIR")).join("layercheck").join(name);
    let _ = fs::remove_dir_all(&root);
    let write = |path: &str, text: &str| {
        let path = root.join(path);
        fs::create_dir_all(path.parent().expect("a parent")).expect("create the folder");
        fs::write(path, text).expect("write the file");
    };
    write("Cargo.toml", ROOT_MANIFEST);
    for (krate, tier, deps) in [("traits", "contract", traits_deps), ("runner", "runner", runner_deps)] {
        let manifest =
            format!("[package]\nname = \"{krate}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n\n[package.metadata.cleantest]\ntier = \"{tier}\"\nrole = \"surface\"\n\n[dependencies]\n{deps}\n");
        write(&format!("crates/{krate}/Cargo.toml"), &manifest);
        write(&format!("crates/{krate}/src/lib.rs"), "//! Planted.\n");
    }
    root
}

fn layercheck(root: &Path) -> (bool, String) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_xtask"));
    command.arg("--manifest-path").arg(root.join("Cargo.toml")).arg("layercheck");
    let Output { status, stdout, stderr } = command.output().expect("run xtask");
    (status.success(), format!("{}{}", String::from_utf8_lossy(&stdout), String::from_utf8_lossy(&stderr)))
}

#[test]
fn a_downward_workspace_passes() {
    let root = plant("downward", "", r#"traits = { path = "../traits" }"#);
    let (passed, out) = layercheck(&root);
    assert!(passed && out.contains("2 crates, 1 workspace edges, all downward"), "{out}");
}

#[test]
fn a_planted_upward_edge_is_refused() {
    let root = plant("upward", r#"runner = { path = "../runner" }"#, "");
    let (passed, out) = layercheck(&root);
    assert!(!passed, "{out}");
    assert!(out.contains("refused: upward edge: `traits` (contract) depends on `runner` (runner)"), "{out}");
}

/// The `runner` crate's dependency on `traits`, as [`plant`] writes it.
const TRAITS: &str = r#"traits = { path = "../traits" }"#;

/// A planted member: its folder, tier, role, whether it is `publish = false`, and its dependency
/// sections as written.
struct Member<'a> {
    folder: &'a str,
    tier: &'a str,
    role: &'a str,
    unpublished: bool,
    deps: &'a str,
}

/// Writes the `traits`/`runner` workspace of [`plant`] with the extra members given, each listed
/// in the root manifest.
fn plant_with(name: &str, runner_deps: &str, members: &[Member<'_>]) -> PathBuf {
    let root = plant(name, "", runner_deps);
    let listed: String = members.iter().filter(|m| !m.folder.starts_with("crates/")).map(|m| format!(", \"{}\"", m.folder)).collect();
    let manifest = ROOT_MANIFEST.replace(r#"members = ["crates/*"]"#, &format!(r#"members = ["crates/*"{listed}]"#));
    fs::write(root.join("Cargo.toml"), manifest).expect("write the root manifest");
    for m in members {
        let krate = m.folder.rsplit('/').next().expect("a folder name");
        let publish = if m.unpublished { "publish = false\n" } else { "" };
        let manifest = format!(
            "[package]\nname = \"{krate}\"\nversion = \"0.0.0\"\nedition = \"2024\"\n{publish}\n[package.metadata.cleantest]\ntier = \"{}\"\nrole = \"{}\"\n\n{}\n",
            m.tier, m.role, m.deps
        );
        let dir = root.join(m.folder);
        fs::create_dir_all(dir.join("src")).expect("create the folder");
        fs::write(dir.join("Cargo.toml"), manifest).expect("write the manifest");
        fs::write(dir.join("src/lib.rs"), "//! Planted.\n").expect("write the source");
    }
    root
}

/// The runner tier's test package and one fixture, both where they belong.
fn test_tree<'a>(fixture_publish: bool, kit_deps: &'a str) -> [Member<'a>; 2] {
    [
        Member {
            folder: "tests/runner/runner-tests",
            tier: "runner",
            role: "tests",
            unpublished: true,
            deps: "[dev-dependencies]\nrunner = { path = \"../../../crates/runner\" }\nkit = { path = \"../fixtures/kit\" }",
        },
        Member {
            folder: "tests/runner/fixtures/kit",
            tier: "runner",
            role: "fixture",
            unpublished: !fixture_publish,
            deps: kit_deps,
        },
    ]
}

#[test]
fn test_only_packages_in_their_folders_pass() {
    let root = plant_with("tests-tree", TRAITS, &test_tree(false, "[dependencies]\nrunner = { path = \"../../../../crates/runner\" }"));
    let (passed, out) = layercheck(&root);
    assert!(passed, "{out}");
}

#[test]
fn a_planted_publishable_fixture_is_refused() {
    let root = plant_with("tests-published", TRAITS, &test_tree(true, ""));
    let (passed, out) = layercheck(&root);
    assert!(!passed, "{out}");
    assert!(out.contains("refused: `kit` sits under `tests/` and may be published"), "{out}");
}

#[test]
fn a_planted_misplaced_test_package_is_refused() {
    let mut members = test_tree(false, "");
    members[0].folder = "tests/runner/fixtures/runner-tests";
    members[0].deps = "";
    let root = plant_with("tests-misplaced", TRAITS, &members);
    let (passed, out) = layercheck(&root);
    assert!(!passed, "{out}");
    assert!(
        out.contains("refused: `runner-tests` (role `tests`) sits at `tests/runner/fixtures/runner-tests`; its place is `tests/runner/runner-tests`"),
        "{out}"
    );
}

#[test]
fn a_planted_test_only_role_in_crates_is_refused() {
    let stray = Member {
        folder: "crates/stray",
        tier: "runner",
        role: "fixture",
        unpublished: true,
        deps: "",
    };
    let root = plant_with("tests-in-crates", TRAITS, &[stray]);
    let (passed, out) = layercheck(&root);
    assert!(!passed, "{out}");
    assert!(out.contains("refused: `stray` has the test-only role `fixture` but sits at `crates/stray`, outside `tests/`"), "{out}");
}

#[test]
fn a_planted_shipping_dependency_on_the_tests_tree_is_refused() {
    let [_, kit] = test_tree(false, "");
    let root = plant_with("ships-on-tests", &format!("{TRAITS}\nkit = {{ path = \"../../tests/runner/fixtures/kit\" }}"), &[kit]);
    let (passed, out) = layercheck(&root);
    assert!(!passed, "{out}");
    assert!(out.contains("refused: `runner` ships from `crates/` and depends on `kit`, a package under `tests/`"), "{out}");
    assert_eq!(out.matches("refused:").count(), 1, "one bad edge, one refusal: {out}");
}

#[test]
fn a_planted_fixture_at_another_version_is_refused() {
    let root = plant_with("tests-versioned", TRAITS, &test_tree(false, ""));
    let manifest = root.join("tests/runner/fixtures/kit/Cargo.toml");
    let text = fs::read_to_string(&manifest).expect("the manifest").replace("version = \"0.0.0\"", "version = \"0.3.0\"");
    fs::write(&manifest, text).expect("write the manifest");
    let (passed, out) = layercheck(&root);
    assert!(!passed, "{out}");
    assert!(out.contains("refused: `kit` sits under `tests/` at version `0.3.0`: a test-only package is `0.0.0`"), "{out}");
}

#[test]
fn a_planted_prefixed_fixture_is_refused() {
    let prefixed = Member {
        folder: "tests/runner/fixtures/planted-kit",
        tier: "runner",
        role: "fixture",
        unpublished: true,
        deps: "",
    };
    let root = plant_with("tests-prefixed", TRAITS, &[prefixed]);
    let (passed, out) = layercheck(&root);
    assert!(!passed, "{out}");
    assert!(out.contains("refused: `planted-kit` sits under `tests/` with the project prefix `planted-`"), "{out}");
}
