//! The guide's manifest lines name what the crates depend on, with the same features, and its
//! `clippy.toml` lines are the sample crate's own. A test crate's manifest (`[dev-dependencies]`)
//! is the runner tier's test package; a library's (`[dependencies]`, `[features]`) is the sample
//! systems' crate.

use std::fs;

use super::{Report, home::Homes};

const MANIFESTS: [&str; 6] = [
    "tests/runner/runner-tests/tests/guide_dev_manifest.toml",
    "tests/runner/runner-tests/tests/guide_manifest.toml",
    "tests/runner/runner-tests/tests/guide_googletest_manifest.toml",
    "tests/runner/runner-tests/tests/guide_kit_manifest.toml",
    "tests/runner/runner-tests/tests/guide_world_manifest.toml",
    "tests/runner/runner-tests/tests/guide_generate_manifest.toml",
];
const LIBRARY: &str = "tests/runner/fixtures/programs/Cargo.toml";
const TESTS: &str = "tests/runner/runner-tests/Cargo.toml";

/// Returns the lines of table `[name]`, without blanks and comments.
pub(crate) fn table<'a>(text: &'a str, name: &str) -> Vec<&'a str> {
    let head = format!("[{name}]");
    text.lines()
        .skip_while(|l| l.trim() != head)
        .skip(1)
        .take_while(|l| !l.starts_with('['))
        .filter(|l| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .collect()
}

/// Returns the features a dependency line turns on.
pub(crate) fn features(line: &str) -> Vec<String> {
    line.split_once("features = [")
        .map(|(_, r)| {
            r.split(']')
                .next()
                .unwrap_or_default()
                .split(',')
                .map(|f| f.trim().trim_matches('"').to_owned())
                .filter(|f| !f.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

/// The dependency a line names: `name = …` or `name.workspace = true`.
fn key(line: &str) -> &str {
    let k = line.split('=').next().unwrap_or_default().trim();
    k.strip_suffix(".workspace").unwrap_or(k)
}

/// Checks each manifest the guide shows against the crates, and the guide's clippy lines.
pub(crate) fn check(homes: &Homes, report: &mut Report) {
    let read = |rel: &str| fs::read_to_string(homes.root().join(rel)).unwrap_or_default();
    let (library, tests) = (read(LIBRARY), read(TESTS));
    for m in MANIFESTS {
        let Some(found) = homes.resolve(m) else {
            report.problem(format!("{m}: no such file"));
            continue;
        };
        let readme = fs::read_to_string(found).unwrap_or_default();
        let squash = |l: &str| l.split_whitespace().collect::<String>();
        let have: Vec<String> = table(&library, "features").iter().map(|l| squash(l)).collect();
        for line in table(&readme, "features") {
            if !have.contains(&squash(line)) {
                report.problem(format!("{m}: feature line `{line}` is not {LIBRARY}'s"));
            }
        }
        for (t, ours, path) in [("dependencies", &library, LIBRARY), ("dev-dependencies", &tests, TESTS)] {
            let have = table(ours, t);
            for line in table(&readme, t) {
                match have.iter().find(|l| key(l) == key(line)) {
                    None => report.problem(format!("{m}: [{t}] `{}` is not in {path}", key(line))),
                    Some(mine) => {
                        let on = features(mine);
                        for f in features(line).iter().filter(|f| !on.contains(f)) {
                            report.problem(format!("{m}: [{t}] `{}` turns on `{f}`, which {path} does not", key(line)));
                        }
                    }
                }
            }
        }
        report.checked(format!("{m}: against {LIBRARY} and {TESTS}"));
    }
    // The guide's clippy.toml is the sample crate's own, without the lines only this
    // workspace's tests need.
    let (shown, ours) = ("tests/runner/runner-tests/tests/guide_clippy.toml", "tests/runner/fixtures/programs/clippy.toml");
    match (homes.resolve(shown), homes.resolve(ours)) {
        (Some(s), Some(o)) => {
            let have: Vec<String> = fs::read_to_string(o).unwrap_or_default().lines().map(|l| l.trim().to_owned()).collect();
            for line in fs::read_to_string(s).unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()) {
                if !have.iter().any(|h| h == line) {
                    report.problem(format!("{shown}: `{line}` is not a line of {ours}"));
                }
            }
            report.checked(format!("{shown}: against {ours}"));
        }
        _ => report.problem(format!("{shown} or {ours}: no such file")),
    }
}
