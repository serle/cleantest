//! The layer check's own checks: tiers, roles and the edges it refuses.

use serde_json::{Value, json};

use super::{rules, rules::Violation};
use crate::metadata::{Metadata, Release, Requirement};

const ROOT: &str = "/planted";

/// A member in `crates/`: name, tier, role, and its path dependencies as (name, folder, kind).
fn member(name: &str, tier: &str, role: &str, deps: &[(&str, &str, Option<&str>)]) -> Value {
    member_at(&format!("crates/{name}"), name, tier, role, deps)
}

/// A member in `folder`, published nowhere when it sits under `tests/`.
fn member_at(folder: &str, name: &str, tier: &str, role: &str, deps: &[(&str, &str, Option<&str>)]) -> Value {
    let dependencies: Vec<Value> = deps
        .iter()
        .map(|(dep, folder, kind)| json!({ "name": dep, "kind": kind, "path": format!("{ROOT}/{folder}") }))
        .collect();
    let publish = if folder.starts_with("tests/") { json!([]) } else { Value::Null };
    json!({
        "name": name,
        "version": if folder.starts_with("tests/") { "0.0.0" } else { "0.1.0" },
        "manifest_path": format!("{ROOT}/{folder}/Cargo.toml"),
        "rust_version": "1.100",
        "publish": publish,
        "metadata": { "cleantest": { "tier": tier, "role": role, "leaf": name == "cleantest-machine" } },
        "dependencies": dependencies,
    })
}

fn workspace(packages: Vec<Value>) -> Metadata {
    serde_json::from_value(json!({
        "workspace_root": ROOT,
        "packages": packages,
        "metadata": { "cleantest": { "prefix": "cleantest", "tiers": [
            { "name": "macros", "cross-cutting": true, "owns": "the proc macros" },
            { "name": "contract", "owns": "the production face" },
            { "name": "families", "owns": "the device families" },
            { "name": "runner", "owns": "the runner" },
        ] } },
    }))
    .expect("a well-formed planted workspace")
}

/// The designed shape, in small: every edge points down or into the cross-cutting tier.
fn designed() -> Vec<Value> {
    vec![
        member("cleantest-macros", "macros", "macros", &[]),
        member("cleantest-machine", "contract", "internal", &[]),
        member(
            "cleantest-contract",
            "contract",
            "surface",
            &[("cleantest-macros", "crates/cleantest-macros", None), ("cleantest-machine", "crates/cleantest-machine", None)],
        ),
        member(
            "cleantest",
            "runner",
            "surface",
            &[("cleantest-contract", "crates/cleantest-contract", None), ("cleantest-macros", "crates/cleantest-macros", None)],
        ),
        member_at(
            "tests/runner/fixtures/programs",
            "programs",
            "runner",
            "fixture",
            &[("cleantest-contract", "crates/cleantest-contract", None), ("cleantest", "crates/cleantest", None)],
        ),
        member_at(
            "tests/runner/fixtures/kit-outside",
            "kit-outside",
            "runner",
            "fixture",
            &[("programs", "tests/runner/fixtures/programs", None), ("cleantest", "crates/cleantest", None)],
        ),
        member_at(
            "tests/runner/runner-tests",
            "runner-tests",
            "runner",
            "tests",
            &[("cleantest", "crates/cleantest", Some("dev")), ("programs", "tests/runner/fixtures/programs", Some("dev"))],
        ),
    ]
}

/// The resolved graph's registry releases: the world's crates and forktools', each publisher's
/// crates naming one repository.
fn releases() -> Vec<Release> {
    let registry = "registry+https://github.com/rust-lang/crates.io-index";
    let requires = |names: &[&str]| names.iter().map(|n| Requirement { name: (*n).into(), kind: None }).collect::<Vec<_>>();
    [
        ("worldports", "https://github.com/x/worldports", requires(&[])),
        ("worldports-host", "https://github.com/x/worldports", requires(&["worldports", "forkserver", "childsafe", "libc"])),
        ("forkserver", "https://github.com/x/forktools.git", requires(&["libc"])),
        ("childsafe", "https://github.com/x/forktools/", requires(&["libc"])),
        ("libc", "https://github.com/rust-lang/libc", requires(&[])),
    ]
    .map(|(name, repo, dependencies)| Release {
        name: name.into(),
        source: Some(registry.into()),
        repository: Some(repo.into()),
        dependencies,
    })
    .to_vec()
}

fn refusals(packages: Vec<Value>) -> Vec<Violation> {
    rules::check(&workspace(packages), &releases()).0
}

fn with_edge(from: &str, dep: (&str, &str, Option<&str>)) -> Vec<Value> {
    let mut packages = designed();
    let package = packages.iter_mut().find(|p| p["name"] == from).expect("a designed member");
    let (name, folder, kind) = dep;
    package["dependencies"]
        .as_array_mut()
        .expect("an array")
        .push(json!({ "name": name, "kind": kind, "path": format!("{ROOT}/{folder}") }));
    packages
}

#[test]
fn the_designed_shape_passes() {
    let (violations, edges) = rules::check(&workspace(designed()), &releases());
    assert_eq!(violations, []);
    assert_eq!(edges, 10);
}

#[test]
fn a_planted_upward_edge_is_refused() {
    let found = refusals(with_edge("cleantest-contract", ("cleantest", "crates/cleantest", None)));
    let upward = Violation::Upward {
        from: "cleantest-contract".into(),
        from_tier: "contract".into(),
        to: "cleantest".into(),
        to_tier: "runner".into(),
        kind: String::new(),
    };
    assert_eq!(found, [upward]);
}

#[test]
fn an_upward_dev_dependency_is_refused_too() {
    let found = refusals(with_edge("cleantest-contract", ("cleantest", "crates/cleantest", Some("dev"))));
    assert!(matches!(found.as_slice(), [Violation::Upward { kind, .. }] if kind.contains("dev")), "{found:?}");
}

#[test]
fn an_internal_crate_is_refused_across_tiers() {
    let found = refusals(with_edge("cleantest", ("cleantest-machine", "crates/cleantest-machine", None)));
    assert!(matches!(found.as_slice(), [Violation::InternalAcrossTiers { from, .. }] if from == "cleantest"), "{found:?}");
}

#[test]
fn a_leaf_with_a_workspace_dependency_is_refused() {
    let found = refusals(with_edge("cleantest-machine", ("cleantest-macros", "crates/cleantest-macros", None)));
    assert!(matches!(found.as_slice(), [Violation::LeafDepends { from, .. }] if from == "cleantest-machine"), "{found:?}");
    let found = refusals(with_edge("cleantest-macros", ("cleantest-machine", "crates/cleantest-machine", Some("dev"))));
    assert!(found.iter().any(|v| matches!(v, Violation::LeafDepends { from, .. } if from == "cleantest-macros")), "{found:?}");
}

#[test]
fn nothing_depends_on_a_test_package() {
    let found = refusals(with_edge("cleantest", ("runner-tests", "tests/runner/runner-tests", Some("dev"))));
    assert!(matches!(found.as_slice(), [Violation::OnTests { from, .. }] if from == "cleantest"), "{found:?}");
    let found = refusals(with_edge("kit-outside", ("runner-tests", "tests/runner/runner-tests", Some("dev"))));
    assert!(matches!(found.as_slice(), [Violation::OnTests { from, .. }] if from == "kit-outside"), "{found:?}");
}

#[test]
fn an_undeclared_or_misdeclared_crate_is_refused() {
    let mut packages = designed();
    packages.push(json!({ "name": "stray", "version": "0.1.0", "manifest_path": format!("{ROOT}/crates/stray/Cargo.toml"), "dependencies": [] }));
    packages.push(member("odd", "runner", "facade", &[]));
    packages.push(member("lost", "middle", "surface", &[]));
    let found = refusals(packages);
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(found.contains(&Violation::Undeclared { package: "stray".into() }));
    assert!(found.contains(&Violation::UnknownRole {
        package: "odd".into(),
        role: "facade".into()
    }));
    assert!(found.contains(&Violation::UnknownTier {
        package: "lost".into(),
        tier: "middle".into()
    }));
}

/// A member of the designed shape, by name.
fn designed_member<'p>(packages: &'p mut [Value], name: &str) -> &'p mut Value {
    packages.iter_mut().find(|p| p["name"] == name).expect("a designed member")
}

#[test]
fn a_package_under_tests_that_may_publish_is_refused() {
    let mut packages = designed();
    designed_member(&mut packages, "programs")["publish"] = Value::Null;
    designed_member(&mut packages, "runner-tests")["publish"] = json!(["crates-io"]);
    let found = refusals(packages);
    assert_eq!(
        found,
        [Violation::TestsPublished { package: "programs".into() }, Violation::TestsPublished { package: "runner-tests".into() }]
    );
}

#[test]
fn a_tier_test_package_away_from_its_tier_folder_is_refused() {
    let mut packages = designed();
    designed_member(&mut packages, "runner-tests")["manifest_path"] = json!(format!("{ROOT}/tests/contract/runner-tests/Cargo.toml"));
    let found = refusals(packages);
    let misplaced = Violation::Misplaced {
        package: "runner-tests".into(),
        role: "tests".into(),
        path: "tests/contract/runner-tests".into(),
        expected: "`tests/runner/runner-tests`".into(),
    };
    assert_eq!(found, [misplaced]);
}

#[test]
fn a_fixture_outside_its_tiers_fixtures_folder_is_refused() {
    let mut packages = designed();
    designed_member(&mut packages, "kit-outside")["manifest_path"] = json!(format!("{ROOT}/tests/runner/kit-outside/Cargo.toml"));
    let found = refusals(packages);
    assert!(
        matches!(found.as_slice(), [Violation::Misplaced { package, expected, .. }] if package == "kit-outside" && expected == "`tests/runner/fixtures/<name>`"),
        "{found:?}"
    );
    let mut packages = designed();
    designed_member(&mut packages, "kit-outside")["manifest_path"] = json!(format!("{ROOT}/tests/contract/fixtures/kit-outside/Cargo.toml"));
    let found = refusals(packages);
    assert!(matches!(found.as_slice(), [Violation::Misplaced { package, .. }] if package == "kit-outside"), "{found:?}");
}

#[test]
fn a_shipping_role_under_tests_is_refused() {
    let mut packages = designed();
    packages.push(member_at("tests/runner/fixtures/stray", "stray", "runner", "surface", &[]));
    let found = refusals(packages);
    assert!(
        matches!(found.as_slice(), [Violation::Misplaced { package, expected, .. }] if package == "stray" && expected == "`crates/`"),
        "{found:?}"
    );
}

#[test]
fn a_test_only_role_outside_tests_is_refused() {
    let mut packages = designed();
    packages.push(member("cleantest-fixture-stray", "runner", "fixture", &[]));
    packages.push(member("cleantest-stray-tests", "runner", "tests", &[]));
    let found = refusals(packages);
    let outside = |package: &str, role: &str| Violation::TestRoleOutsideTests {
        package: package.into(),
        role: role.into(),
        path: format!("crates/{package}"),
    };
    assert_eq!(found, [outside("cleantest-fixture-stray", "fixture"), outside("cleantest-stray-tests", "tests")]);
}

#[test]
fn a_shipping_crate_never_takes_a_tests_package_as_a_normal_or_build_dependency() {
    for kind in [None, Some("build")] {
        let found = refusals(with_edge("cleantest", ("programs", "tests/runner/fixtures/programs", kind)));
        assert!(
            matches!(found.as_slice(), [Violation::ShipsOnTestsTree { from, to, .. }] if from == "cleantest" && to == "programs"),
            "one bad edge, one refusal: {found:?}"
        );
    }
    let found = refusals(with_edge("cleantest", ("programs", "tests/runner/fixtures/programs", Some("dev"))));
    assert!(!found.iter().any(|v| matches!(v, Violation::ShipsOnTestsTree { .. })), "{found:?}");
}

#[test]
fn only_a_test_only_package_of_its_tier_may_depend_on_a_fixture() {
    let found = refusals(with_edge("cleantest", ("kit-outside", "tests/runner/fixtures/kit-outside", Some("dev"))));
    assert!(
        matches!(found.as_slice(), [Violation::OnFixture { from, to, .. }] if from == "cleantest" && to == "kit-outside"),
        "{found:?}"
    );
    let mut packages = designed();
    packages.push(member_at(
        "tests/contract/contract-tests",
        "contract-tests",
        "contract",
        "tests",
        &[("programs", "tests/runner/fixtures/programs", Some("dev"))],
    ));
    let found = refusals(packages);
    assert!(found.iter().any(|v| matches!(v, Violation::OnFixture { from, .. } if from == "contract-tests")), "{found:?}");
}

#[test]
fn a_package_under_tests_at_another_version_is_refused() {
    let mut packages = designed();
    designed_member(&mut packages, "programs")["version"] = json!("0.3.0");
    let found = refusals(packages);
    let versioned = Violation::TestsVersioned {
        package: "programs".into(),
        version: "0.3.0".into(),
    };
    assert_eq!(found, [versioned]);
}

#[test]
fn a_package_under_tests_with_the_project_prefix_is_refused() {
    let mut packages = designed();
    packages.push(member_at("tests/runner/fixtures/cleantest-onedep", "cleantest-onedep", "runner", "fixture", &[]));
    packages.push(member_at("tests/runner/fixtures/cleantestish", "cleantestish", "runner", "fixture", &[]));
    let found = refusals(packages);
    let prefixed = Violation::TestsPrefixed {
        package: "cleantest-onedep".into(),
        prefix: "cleantest".into(),
    };
    assert_eq!(found, [prefixed]);
}

/// Gives the designed member `name` a registry dependency `forkserver` with `req` as its version
/// requirement, or a git one when `git`.
fn add_forkserver(packages: &mut [Value], name: &str, req: &str, git: bool) {
    add_registry(packages, name, "forkserver", req, git);
}

/// Gives the designed member `name` a dependency `dep` with `req` as its version requirement, from
/// the registry or, when `git`, from git.
fn add_registry(packages: &mut [Value], name: &str, dep: &str, req: &str, git: bool) {
    let source = if git {
        "git+file:///forktools?rev=65b422d"
    } else {
        "registry+https://github.com/rust-lang/crates.io-index"
    };
    let dep = json!({ "name": dep, "kind": null, "source": source, "req": req });
    designed_member(packages, name)["dependencies"].as_array_mut().expect("an array").push(dep);
}

/// The same name from another owner is refused, and so is a plain URL, which is no git source.
#[test]
fn only_the_repositories_not_published_yet_are_read_from_git() {
    for (url, refused) in [("https://github.com/serle/devlib", false), ("https://github.com/other/devlib", true)] {
        assert_eq!(rules::is_unpublished(&format!("git+{url}?branch=main#26e1328")), !refused);
        assert!(!rules::is_unpublished(url));
    }
}

#[test]
fn a_git_dependency_is_refused_exact_or_not() {
    let mut packages = designed();
    add_forkserver(&mut packages, "runner-tests", "=0.1.0", true);
    let git = Violation::GitSource {
        from: "runner-tests".into(),
        dep: "forkserver".into(),
    };
    assert_eq!(refusals(packages), [git]);
}

#[test]
fn a_pinned_dependency_without_one_exact_release_is_refused() {
    for req in ["*", "^0.1.0", ">=0.1.0", "=0.1.0, <0.2", "=0.1", "=0"] {
        let mut packages = designed();
        add_forkserver(&mut packages, "cleantest-contract", "=0.1.0", false);
        add_forkserver(&mut packages, "runner-tests", req, false);
        let inexact = Violation::PinInexact {
            from: "runner-tests".into(),
            dep: "forkserver".into(),
            req: req.into(),
        };
        assert_eq!(refusals(packages), [inexact], "{req}");
    }
    let mut packages = designed();
    add_forkserver(&mut packages, "cleantest-contract", "=0.1.0", false);
    add_forkserver(&mut packages, "runner-tests", "=0.1.1", false);
    let twice = Violation::PinnedTwice {
        dep: "forkserver".into(),
        reqs: vec!["=0.1.0".into(), "=0.1.1".into()],
    };
    assert_eq!(refusals(packages), [twice]);
    let mut packages = designed();
    add_forkserver(&mut packages, "cleantest-contract", "=0.1.0", false);
    add_forkserver(&mut packages, "runner-tests", "=0.1.0", false);
    assert_eq!(refusals(packages), []);
}

#[test]
fn the_pinned_set_is_derived_from_the_exact_requirements_and_their_publishers() {
    let mut packages = designed();
    add_registry(&mut packages, "cleantest-contract", "childsafe", "=0.1.0", false);
    add_registry(&mut packages, "cleantest-contract", "libc", "0.2", false);
    let pinned: Vec<String> = rules::pinned(&workspace(packages.clone()), &releases()).into_iter().collect();
    assert_eq!(pinned, ["childsafe", "forkserver", "worldports", "worldports-host"]);
    assert_eq!(refusals(packages), []);
}

#[test]
fn a_loosened_requirement_beside_a_pinned_sibling_is_refused() {
    // `worldports-host` stays pinned through `worldports` (the contract), `forkserver` through
    // `childsafe`: one publisher's crates are pinned together.
    let mut packages = designed();
    add_registry(&mut packages, "cleantest-contract", "worldports-host", "^0.2.0", false);
    add_registry(&mut packages, "cleantest-contract", "childsafe", "=0.1.0", false);
    add_registry(&mut packages, "runner-tests", "forkserver", "0.1.0", false);
    let inexact = |from: &str, dep: &str, req: &str| Violation::PinInexact {
        from: from.into(),
        dep: dep.into(),
        req: req.into(),
    };
    assert_eq!(
        refusals(packages),
        [inexact("cleantest-contract", "worldports-host", "^0.2.0"), inexact("runner-tests", "forkserver", "0.1.0")]
    );
}

#[test]
fn a_world_crates_dependency_from_its_publisher_is_pinned_with_every_sibling_loosened() {
    // Both forktools crates loosened together: no member pins either, but `worldports-host`
    // requires them and they share the contract's owner, so they stay pinned (their repository
    // URLs differ only by `.git` and `/`). `libc`, another owner's, is not pinned.
    let mut packages = designed();
    add_registry(&mut packages, "cleantest-contract", "forkserver", "0.1.0", false);
    add_registry(&mut packages, "cleantest-contract", "childsafe", "0.1.0", false);
    add_registry(&mut packages, "cleantest-contract", "libc", "0.2", false);
    let inexact = |dep: &str| Violation::PinInexact {
        from: "cleantest-contract".into(),
        dep: dep.into(),
        req: "0.1.0".into(),
    };
    assert_eq!(refusals(packages), [inexact("forkserver"), inexact("childsafe")]);
}

#[test]
fn a_pinned_crate_resolved_from_a_path_is_refused() {
    // A path `[patch]` or a `path =` key beside the version: the resolved package has no source.
    let mut patched = releases();
    patched[0].source = None;
    let found = rules::check(&workspace(designed()), &patched).0;
    let path = Violation::PinNotPublished {
        dep: "worldports".into(),
        from: "a path".into(),
    };
    assert_eq!(found, [path]);
}

/// The designed shape with a family's crate, `name`, which takes the driver library from outside.
fn with_family(name: &str) -> Vec<Value> {
    let mut packages = designed();
    packages.push(member(
        name,
        "families",
        "surface",
        &[("cleantest-contract", "crates/cleantest-contract", None), ("devlib-toy", "../devlib/crates/devlib-toy", None)],
    ));
    packages
}

#[test]
fn a_family_crate_depends_on_the_driver_library() {
    assert_eq!(refusals(with_family("cleantest-sim-toy")), []);
}

#[test]
fn the_driver_library_is_no_other_tiers_dependency() {
    for dep in ["devlib", "devlib-toy"] {
        let found = refusals(with_edge("cleantest-contract", (dep, "../devlib/crates/any", Some("dev"))));
        let outside = Violation::DriverOutsideFamilies {
            from: "cleantest-contract".into(),
            tier: "contract".into(),
            dep: dep.into(),
        };
        assert_eq!(found, [outside]);
    }
    assert_eq!(refusals(with_edge("cleantest-contract", ("devlibrary", "../x", None))), []);
}

#[test]
fn a_family_crate_is_named_for_its_family() {
    let misnamed = Violation::FamilyMisnamed { package: "cleantest-toy".into() };
    assert_eq!(refusals(with_family("cleantest-toy")), [misnamed]);
}
