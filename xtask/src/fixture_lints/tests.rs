//! The fixture-lints lane's own checks: the configuration lookup and the reading of clippy's
//! messages.

use std::{
    collections::{BTreeMap, BTreeSet},
    env, fs,
    path::PathBuf,
    process,
};

use super::{LINTS, missing, nearest_config, reported};

fn message(code: &str, file: &str) -> String {
    serde_json::json!({
        "reason": "compiler-message",
        "message": { "code": { "code": code }, "spans": [{ "file_name": file, "is_primary": true }] },
    })
    .to_string()
}

#[test]
fn the_nearest_config_wins_and_the_root_is_the_last_tried() {
    let root = env::temp_dir().join(format!("fixture-lints-lookup-{}", process::id()));
    let _ = fs::remove_dir_all(&root);
    let tier = root.join("tests/runner/fixtures");
    for d in ["a", "b"] {
        fs::create_dir_all(tier.join(d)).expect("create the folder");
    }
    fs::write(root.join("clippy.toml"), "").expect("write");
    assert_eq!(nearest_config(&root, &tier.join("a")), Some(root.join("clippy.toml")));
    fs::write(tier.join("clippy.toml"), "").expect("write");
    fs::write(tier.join("b/clippy.toml"), "").expect("write");
    assert_eq!(nearest_config(&root, &tier.join("a")), Some(tier.join("clippy.toml")));
    assert_eq!(nearest_config(&root, &tier.join("b")), Some(tier.join("b/clippy.toml")));
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn a_probe_with_every_lint_passes_and_a_quiet_one_is_named() {
    let (a, b) = (PathBuf::from("tests/runner/fixtures/a"), PathBuf::from("tests/runner/fixtures/b"));
    let mut lines: Vec<String> = LINTS.iter().map(|l| message(l, "tests/runner/fixtures/a/src/lib.rs")).collect();
    lines.push(message("clippy::print_stdout", "tests/runner/fixtures/b/src/lib.rs"));
    lines.push(r#"{"reason":"compiler-artifact"}"#.to_owned());
    let found = reported(&lines.join("\n"));
    assert_eq!(found.get(&a).map(BTreeSet::len), Some(4));
    let gone = missing(&[a, b], &found);
    assert_eq!(gone.len(), 1, "{gone:?}");
    assert!(
        gone[0].starts_with("tests/runner/fixtures/b: clippy reports no clippy::print_stderr, clippy::dbg_macro, clippy::unwrap_used"),
        "{gone:?}"
    );
    assert_eq!(missing(&[PathBuf::from("tests/x/fixtures/c")], &BTreeMap::new()).len(), 1);
}
