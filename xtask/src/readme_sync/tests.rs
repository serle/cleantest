//! The lane's own checks: planted mistakes are found.

use std::{fs, path::Path};

use super::{
    Page,
    blocks::in_order,
    check,
    figures::{Figure, wrong},
};

fn root() -> &'static Path {
    Path::new(concat!(env!("CARGO_MANIFEST_DIR"), "/.."))
}

fn readme(doc: &str) -> Page {
    Page {
        name: "README.md".to_owned(),
        text: doc.to_owned(),
    }
}

fn readme_problems(doc: &str) -> Vec<String> {
    check(root(), &[readme(doc)])
        .expect("the homes load")
        .problems
        .into_iter()
        .filter(|p| p.starts_with("README.md:") && !p.contains("figures.yaml"))
        .collect()
}

#[test]
fn a_block_that_misquotes_its_file_is_found() {
    let file = fs::read_to_string(root().join("tests/runner/runner-tests/tests/guide_first.rs")).expect("the program");
    let quote = |body: &str| format!("<!-- file: tests/runner/runner-tests/tests/guide_first.rs -->\n```rust\n{body}```\n");
    assert!(readme_problems(&quote(&file)).is_empty());
    let found = readme_problems(&quote(&file.replacen("expect", "expectt", 1)));
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(
        found[0].starts_with("README.md:2: the block differs from tests/runner/runner-tests/tests/guide_first.rs at its line"),
        "{found:?}"
    );
}

#[test]
fn an_output_block_that_misquotes_its_golden_is_found() {
    let golden = fs::read_to_string(root().join("tests/runner/runner-tests/tests/goldens/mismatch.txt")).expect("the golden");
    let quote = |body: &str| format!("<!-- output: the `mismatch` golden, `tests/runner/runner-tests/tests/goldens/mismatch.txt` -->\n```text\n{body}```\n");
    assert!(readme_problems(&quote(&golden)).is_empty());
    let wrong = golden.replacen("expected 5100", "expected 5101", 1);
    assert_eq!(
        readme_problems(&quote(&wrong)),
        vec!["README.md:2: the output block is not what tests/runner/runner-tests/tests/goldens/mismatch.txt holds".to_owned()]
    );
}

#[test]
fn an_indented_or_unknown_fence_and_an_unnamed_block_are_found() {
    let found = readme_problems("  ```rust\n  x\n  ```\n```sh\nls\n```\n```text\nx\n```\n");
    assert!(found.iter().any(|p| p.contains("an indented fence")), "{found:?}");
    assert!(found.iter().any(|p| p.contains("fence info string \"sh\"")), "{found:?}");
    assert!(found.iter().any(|p| p.contains("a text block without `<!-- output")), "{found:?}");
}

#[test]
fn an_output_that_names_no_held_file_is_refused_and_a_capture_is_read_in_order() {
    let found = readme_problems("<!-- output: nextest, the test's stderr -->\n```text\nfailed\n```\n");
    assert_eq!(found, vec!["README.md:2: the output comment names no held file: output: nextest, the test's stderr".to_owned()]);
    assert!(in_order("  PASS [   0.003s] a\nSummary [   0.003s] 1", "x\n  PASS [   1.250s] a\ny\nSummary [   9.9s] 1\n"));
    assert!(!in_order("Summary [ 0.1s] 1\n  PASS [ 0.1s] a", "  PASS [ 1s] a\nSummary [ 2s] 1\n"));
}

#[test]
fn a_range_of_lines_is_checked_at_its_lines() {
    let path = "tests/runner/runner-tests/tests/guide_first.rs";
    let file = fs::read_to_string(root().join(path)).expect("the program");
    let body: String = file.split_inclusive('\n').skip(1).take(2).collect();
    let quote = |range: &str| format!("<!-- file: {path} lines {range} -->\n```rust\n{body}```\n");
    assert!(readme_problems(&quote("2-3")).is_empty());
    assert_eq!(
        readme_problems(&quote("3-4")),
        vec![format!("README.md:2: the block differs from {path} lines 3-4; it is at its line 2")]
    );
}

#[test]
fn a_figure_that_is_not_its_files_is_found() {
    let row = r#"[{ quote: 'runs for (\w+) periods', from: { file: .config/nextest.toml, pattern: 'terminate-after = (\d+)' } }]"#;
    let rows: Vec<Figure> = serde_yaml_ng::from_str(row).expect("a row");
    let found = |doc: &str| wrong(root(), &[readme(doc)], &rows).expect("the file reads");
    assert!(found("It runs for\nfour periods.\n").is_empty());
    assert_eq!(found("It runs for five periods.\n").len(), 1);
    assert_eq!(found("It says nothing.\n").len(), 1);
}

#[test]
fn a_link_that_leads_nowhere_is_found() {
    let doc = "# One page\n\n[a](docs/README.md) [b](#one-page) [c](https://example.com/x) `[d](no)`\n";
    assert!(readme_problems(doc).is_empty());
    let found = readme_problems("# One page\n\n[a](docs/nothing.md)\n[b](#two-pages)\n");
    assert_eq!(
        found,
        vec![
            "README.md:3: the link `docs/nothing.md` leads to docs/nothing.md, which does not exist".to_owned(),
            "README.md:4: the link `#two-pages` names a heading README.md does not have".to_owned(),
        ]
    );
}

#[test]
fn a_diagram_wider_than_the_page_is_found() {
    let drawn = |wide: usize| readme_problems(&format!("<!-- diagram -->\n```text\n{}\n```\n", "─".repeat(wide)));
    assert!(drawn(100).is_empty());
    assert_eq!(drawn(101), vec!["README.md:3: a diagram's line of 101 columns, over 100".to_owned()]);
}
